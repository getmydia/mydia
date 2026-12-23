//! Cardigann date filters: `dateparse`/`timeparse`, `timeago`/`reltime` and
//! `fuzzytime` (`Mydia.Indexers.CardigannFilters`).
//!
//! Elixir parses through Timex, so this module ports the parts of Timex the
//! filters reach: the strftime tokenizer and its directive parsers
//! (`Timex.Parse.DateTime.Tokenizers.Strftime`, `Parsers`, `Helpers`), the
//! token application of `Timex.Parse.DateTime.Parser` (input order, zones
//! last), the `{RFC1123}`, `{ISO:Extended}` and default-tokenizer formats that
//! `fuzzytime` tries, and zone name resolution (`Timex.Timezone.name_of/1`:
//! `Etc/UTC` aliases, military letters, numeric offsets, tzdata names and
//! POSIX TZ strings). Output is `DateTime.to_iso8601/1`: `Z` only for
//! `Etc/UTC`, an offset otherwise, and the parsed microsecond precision.
//!
//! Where Elixir raises (an ambiguous wall time in a named zone, an invalid
//! date in an `{ISO:Extended}` value with an offset, `Today 25:00`, a bare
//! `.` number in `timeago`, an out-of-range Unix time), the filter leaves the
//! value unchanged instead of failing the search.

use std::str::FromStr as _;

use chrono::{
    DateTime, Datelike as _, Duration, NaiveDate, NaiveDateTime, NaiveTime, Offset as _,
    TimeZone as _, Timelike as _, Utc, Weekday,
};
use chrono_tz::Tz;

// ---------------------------------------------------------------------------
// Filters
// ---------------------------------------------------------------------------

/// `dateparse`/`timeparse`: parse with a Go or .NET layout, else as an
/// ISO 8601 datetime with an offset; the value unchanged when neither parses.
pub(super) fn dateparse(value: &str, layout: &str, now: DateTime<Utc>) -> String {
    let normalized = value.split_whitespace().collect::<Vec<_>>().join(" ");
    let parsed = match parse_with_layout(&normalized, layout, now) {
        Parse::Ok(stamp) => Some(stamp),
        Parse::Crash => None,
        Parse::Fail => elixir_datetime_from_iso8601(&normalized),
    };
    parsed.map_or_else(|| value.to_owned(), |stamp| stamp.to_iso8601())
}

/// `timeago`/`reltime`: subtract every `<number> <unit>` pair from now.
pub(super) fn timeago(value: &str, now: DateTime<Utc>) -> String {
    timeago_stamp(value, now).map_or_else(|| value.to_owned(), |stamp| stamp.to_iso8601())
}

/// `fuzzytime`: Unix seconds or milliseconds, `now`, `... ago`,
/// `Today`/`Yesterday`/`Tomorrow [at] <time>`, then RFC 1123, ISO 8601 and a
/// few numeric layouts.
pub(super) fn fuzzytime(value: &str, now: DateTime<Utc>) -> String {
    fuzzytime_stamp(value, now).map_or_else(|| value.to_owned(), |stamp| stamp.to_iso8601())
}

fn timeago_stamp(value: &str, now: DateTime<Utc>) -> Option<Stamp> {
    let input = value.to_lowercase();
    let input = input.trim();
    if input.contains("now") {
        return Some(Stamp::utc_now(now));
    }
    let cleaned = input.replace(',', "").replace("ago", "").replace("and", "");
    let mut total = 0.0_f64;
    let mut rest = cleaned.as_bytes();
    while let Some((number, unit, after)) = next_amount(rest) {
        // Elixir's `Float.parse/1` fails on a number starting with `.`, and the
        // filter's match on its result raises.
        let number = parse_float_prefix(number)?;
        total += number * unit_seconds(unit);
        rest = after;
    }
    #[expect(
        clippy::cast_possible_truncation,
        reason = "Elixir's round/1 of the total seconds"
    )]
    let seconds = total.round() as i64;
    let at = now.checked_sub_signed(Duration::try_seconds(seconds)?)?;
    Some(Stamp::utc_now(at))
}

/// The next match of Elixir's `~r/([\d.]+)\s*([a-z]+)/` (ASCII classes).
fn next_amount(input: &[u8]) -> Option<(&[u8], &[u8], &[u8])> {
    let is_num = |b: u8| b.is_ascii_digit() || b == b'.';
    let mut start = 0;
    while start < input.len() {
        if !is_num(input[start]) {
            start += 1;
            continue;
        }
        let mut end = start;
        while end < input.len() && is_num(input[end]) {
            end += 1;
        }
        let mut unit_start = end;
        while unit_start < input.len() && is_ascii_space(input[unit_start]) {
            unit_start += 1;
        }
        let mut unit_end = unit_start;
        while unit_end < input.len() && input[unit_end].is_ascii_lowercase() {
            unit_end += 1;
        }
        if unit_end > unit_start {
            return Some((
                &input[start..end],
                &input[unit_start..unit_end],
                &input[unit_end..],
            ));
        }
        // PCRE retries from the next byte; a shorter number run cannot
        // reach a unit either, so skip past it.
        start = end;
    }
    None
}

/// Elixir's `Float.parse/1` on a `[\d.]+` run: the leading `\d+(\.\d+)?`.
fn parse_float_prefix(number: &[u8]) -> Option<f64> {
    let digits = number.iter().take_while(|b| b.is_ascii_digit()).count();
    if digits == 0 {
        return None;
    }
    let mut end = digits;
    if number.get(digits) == Some(&b'.') {
        let fraction = number[digits + 1..]
            .iter()
            .take_while(|b| b.is_ascii_digit())
            .count();
        if fraction > 0 {
            end = digits + 1 + fraction;
        }
    }
    std::str::from_utf8(&number[..end]).ok()?.parse().ok()
}

fn unit_seconds(unit: &[u8]) -> f64 {
    let starts = |prefix: &str| unit.starts_with(prefix.as_bytes());
    let is = |name: &str| unit == name.as_bytes();
    if starts("sec") || is("s") {
        1.0
    } else if starts("min") || is("m") {
        60.0
    } else if starts("hour") || starts("hr") || is("h") {
        3600.0
    } else if starts("day") || is("d") {
        86_400.0
    } else if starts("week") || starts("wk") || is("w") {
        604_800.0
    } else if starts("month") || is("mo") {
        2_592_000.0
    } else if starts("year") || is("y") {
        31_536_000.0
    } else {
        0.0
    }
}

fn fuzzytime_stamp(value: &str, now: DateTime<Utc>) -> Option<Stamp> {
    // `String.trim/1`, then `~r/\s+/` (ASCII whitespace) to one space.
    let input = collapse_ascii_space(value.trim());
    if !input.is_empty() && input.bytes().all(|b| b.is_ascii_digit()) {
        let ts: i64 = input.parse().ok()?;
        let ts = if ts > 10_000_000_000 { ts / 1000 } else { ts };
        return Stamp::from_unix(ts);
    }
    if input.to_lowercase().contains("now") {
        return Some(Stamp::utc_now(now));
    }
    if contains_ascii_word(&input, "ago") {
        return timeago_stamp(&input, now);
    }
    for (word, offset) in [("today", 0), ("yesterday", -1), ("tomorrow", 1)] {
        if starts_with_ascii_ci(&input, word) {
            return relative_day(&input[word.len()..], offset, now);
        }
    }
    common_date_formats(&input, now)
}

fn collapse_ascii_space(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    let mut in_space = false;
    for c in value.chars() {
        if c.is_ascii() && is_ascii_space(c as u8) {
            if !in_space {
                out.push(' ');
            }
            in_space = true;
        } else {
            out.push(c);
            in_space = false;
        }
    }
    out
}

/// PCRE's non-Unicode `\s`.
const fn is_ascii_space(b: u8) -> bool {
    matches!(b, b' ' | b'\t' | b'\n' | 0x0B | 0x0C | b'\r')
}

fn starts_with_ascii_ci(input: &str, word: &str) -> bool {
    input
        .as_bytes()
        .get(..word.len())
        .is_some_and(|head| head.eq_ignore_ascii_case(word.as_bytes()))
}

/// `~r/(?i)\bago\b/` without Unicode: ASCII word boundaries.
fn contains_ascii_word(input: &str, word: &str) -> bool {
    let bytes = input.as_bytes();
    let is_word = |b: u8| b.is_ascii_alphanumeric() || b == b'_';
    (0..bytes.len().saturating_sub(word.len() - 1)).any(|i| {
        bytes[i..i + word.len()].eq_ignore_ascii_case(word.as_bytes())
            && (i == 0 || !is_word(bytes[i - 1]))
            && bytes.get(i + word.len()).is_none_or(|b| !is_word(*b))
    })
}

/// `parse_relative_day/4`: strip `[\s,]*(at\s+)?`, then the time of day.
fn relative_day(rest: &str, day_offset: i64, now: DateTime<Utc>) -> Option<Stamp> {
    let mut rest =
        rest.trim_start_matches(|c: char| c == ',' || (c.is_ascii() && is_ascii_space(c as u8)));
    if starts_with_ascii_ci(rest, "at") {
        let after = &rest[2..];
        let spaces = after.len()
            - after
                .trim_start_matches(|c: char| c.is_ascii() && is_ascii_space(c as u8))
                .len();
        if spaces > 0 {
            rest = &after[spaces..];
        }
    }
    let time_str = rest.trim();
    let date = now
        .date_naive()
        .checked_add_signed(Duration::days(day_offset))?;
    let (time, micro, precision) = if time_str.is_empty() {
        ((0, 0, 0), 0, 0)
    } else if let Some(parsed) = elixir_time_from_iso8601(time_str) {
        parsed
    } else if let Some(time) = short_clock(time_str) {
        // `Time.new!/3` raises on an hour, minute or second out of range.
        let (hour, minute, second) = time;
        if hour > 23 || minute > 59 || second > 59 {
            return None;
        }
        (time, 0, 0)
    } else {
        ((0, 0, 0), 0, 0)
    };
    let wall = Wall {
        year: date.year(),
        month: date.month(),
        day: date.day(),
        hour: time.0,
        minute: time.1,
        second: time.2,
        micro,
        precision,
    };
    Some(Stamp {
        wall,
        zone: StampZone::Utc,
    })
}

/// `~r/^(\d{1,2}):(\d{2})(?::(\d{2}))?$/`.
fn short_clock(input: &str) -> Option<(u32, u32, u32)> {
    let mut c = Cursor::new(input);
    let hour = c.digits(1, 2)?;
    c.literal(':')?;
    let minute = c.digits(2, 2)?;
    let second = if c.eat(':') { c.digits(2, 2)? } else { 0 };
    c.at_end().then_some((hour, minute, second))
}

// ---------------------------------------------------------------------------
// Output
// ---------------------------------------------------------------------------

/// Wall-clock fields as an Elixir `NaiveDateTime`, including invalid
/// intermediate states Timex builds while applying tokens.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Wall {
    year: i32,
    month: u32,
    day: u32,
    hour: u32,
    minute: u32,
    second: u32,
    micro: u32,
    precision: u8,
}

impl Wall {
    /// `Timex.DateTime.Helpers.empty/0`.
    const EMPTY: Self = Self {
        year: 0,
        month: 1,
        day: 1,
        hour: 0,
        minute: 0,
        second: 0,
        micro: 0,
        precision: 0,
    };

    fn from_naive(naive: NaiveDateTime, micro: u32, precision: u8) -> Self {
        Self {
            year: naive.year(),
            month: naive.month(),
            day: naive.day(),
            hour: naive.hour(),
            minute: naive.minute(),
            second: naive.second(),
            micro,
            precision,
        }
    }

    fn date(self) -> Option<NaiveDate> {
        NaiveDate::from_ymd_opt(self.year, self.month, self.day)
    }

    /// `validate_datetime/1`: a real date and a time within 23:59:59.
    fn naive(self) -> Option<NaiveDateTime> {
        let time = NaiveTime::from_hms_micro_opt(self.hour, self.minute, self.second, self.micro)?;
        if self.second > 59 {
            return None;
        }
        Some(NaiveDateTime::new(self.date()?, time))
    }

    fn with_date(self, date: NaiveDate) -> Self {
        Self {
            year: date.year(),
            month: date.month(),
            day: date.day(),
            ..self
        }
    }
}

#[derive(Clone, Copy, Debug)]
enum StampZone {
    /// `Etc/UTC` (also every naive result): printed `Z`.
    Utc,
    /// Any other zone: printed as its total offset.
    Offset(i32),
}

#[derive(Clone, Copy, Debug)]
struct Stamp {
    wall: Wall,
    zone: StampZone,
}

impl Stamp {
    fn utc_now(now: DateTime<Utc>) -> Self {
        let micro = now.timestamp_subsec_micros().min(999_999);
        Self {
            wall: Wall::from_naive(now.naive_utc(), micro, 6),
            zone: StampZone::Utc,
        }
    }

    /// `DateTime.from_unix!/1`, which raises past year 9999.
    fn from_unix(seconds: i64) -> Option<Self> {
        let dt = DateTime::from_timestamp(seconds, 0)?;
        (dt.year() <= 9999).then(|| Self {
            wall: Wall::from_naive(dt.naive_utc(), 0, 0),
            zone: StampZone::Utc,
        })
    }

    /// `DateTime.to_iso8601/1`.
    fn to_iso8601(self) -> String {
        let w = self.wall;
        let year = if w.year < 0 {
            format!("-{:04}", w.year.unsigned_abs())
        } else {
            format!("{:04}", w.year)
        };
        let mut out = format!(
            "{year}-{:02}-{:02}T{:02}:{:02}:{:02}",
            w.month, w.day, w.hour, w.minute, w.second
        );
        if w.precision > 0 {
            let fraction = format!("{:06}", w.micro);
            out.push('.');
            out.push_str(&fraction[..usize::from(w.precision.min(6))]);
        }
        match self.zone {
            StampZone::Utc => out.push('Z'),
            StampZone::Offset(total) => {
                let sign = if total < 0 { '-' } else { '+' };
                let abs = total.unsigned_abs();
                out.push_str(&format!("{sign}{:02}:{:02}", abs / 3600, abs % 3600 / 60));
            }
        }
        out
    }
}

// ---------------------------------------------------------------------------
// Elixir's own ISO 8601 parsers (Calendar.ISO)
// ---------------------------------------------------------------------------

/// `DateTime.from_iso8601/1`: extended format, `T` or space separator, an
/// offset required (`-00:00` refused), converted to UTC.
fn elixir_datetime_from_iso8601(input: &str) -> Option<Stamp> {
    let (sign, body) = match input.as_bytes().first() {
        Some(b'-') => (-1, &input[1..]),
        Some(b'+') => (1, &input[1..]),
        _ => (1, input),
    };
    let mut c = Cursor::new(body);
    let year = c.digits(4, 4)?;
    c.literal('-')?;
    let month = c.digits(2, 2)?;
    c.literal('-')?;
    let day = c.digits(2, 2)?;
    if !(c.eat('T') || c.eat(' ')) {
        return None;
    }
    let (hour, minute, second) = iso_clock(&mut c)?;
    let (micro, precision) = elixir_microsecond(&mut c)?;
    let offset = elixir_offset(c.rest())?;
    let year = sign * i32::try_from(year).ok()?;
    let date = NaiveDate::from_ymd_opt(year, month, day)?;
    let time =
        NaiveTime::from_hms_micro_opt(hour, minute, second, micro).filter(|_| second < 60)?;
    let offset = offset?;
    let utc =
        NaiveDateTime::new(date, time).checked_sub_signed(Duration::seconds(i64::from(offset)))?;
    Some(Stamp {
        wall: Wall::from_naive(utc, micro, precision),
        zone: StampZone::Utc,
    })
}

/// `Time.from_iso8601/1`: optional `T`, `HH:MM:SS`, fraction, any offset.
fn elixir_time_from_iso8601(input: &str) -> Option<((u32, u32, u32), u32, u8)> {
    let mut c = Cursor::new(input.strip_prefix('T').unwrap_or(input));
    let (hour, minute, second) = iso_clock(&mut c)?;
    let (micro, precision) = elixir_microsecond(&mut c)?;
    elixir_offset(c.rest())?;
    (hour <= 23 && minute <= 59 && second <= 59).then_some((
        (hour, minute, second),
        micro,
        precision,
    ))
}

fn iso_clock(c: &mut Cursor<'_>) -> Option<(u32, u32, u32)> {
    let hour = c.digits(2, 2)?;
    c.literal(':')?;
    let minute = c.digits(2, 2)?;
    c.literal(':')?;
    let second = c.digits(2, 2)?;
    Some((hour, minute, second))
}

/// `parse_microsecond/1`: `.` or `,` then digits, six kept.
fn elixir_microsecond(c: &mut Cursor<'_>) -> Option<(u32, u8)> {
    if !(c.eat('.') || c.eat(',')) {
        return Some((0, 0));
    }
    let digits = c.take_while(|ch| ch.is_ascii_digit());
    if digits.is_empty() {
        return None;
    }
    let kept = &digits[..digits.len().min(6)];
    let precision = u8::try_from(kept.len()).ok()?;
    let value: u32 = kept.parse().ok()?;
    Some((value * 10_u32.pow(6 - u32::from(precision)), precision))
}

/// `parse_offset/1`: the whole rest; `None` is a format error, `Some(None)`
/// no offset.
#[expect(
    clippy::option_option,
    reason = "a format error differs from no offset"
)]
fn elixir_offset(rest: &str) -> Option<Option<i32>> {
    match rest {
        "" => return Some(None),
        "Z" => return Some(Some(0)),
        "-00:00" => return None,
        _ => {}
    }
    let bytes = rest.as_bytes();
    let sign = match bytes.first()? {
        b'+' => 1,
        b'-' => -1,
        _ => return None,
    };
    let (h1, h2, m1, m2, tail) = match bytes.len() {
        6.. if bytes[3] == b':' => (bytes[1], bytes[2], bytes[4], bytes[5], &bytes[6..]),
        5.. => (bytes[1], bytes[2], bytes[3], bytes[4], &bytes[5..]),
        3.. => (bytes[1], bytes[2], b'0', b'0', &bytes[3..]),
        _ => return None,
    };
    let valid = (b'0'..=b'2').contains(&h1)
        && h2.is_ascii_digit()
        && (b'0'..=b'5').contains(&m1)
        && m2.is_ascii_digit();
    let hour = i32::from(h1 - b'0') * 10 + i32::from(h2.wrapping_sub(b'0'));
    let minute = i32::from(m1 - b'0') * 10 + i32::from(m2.wrapping_sub(b'0'));
    (valid && hour < 24 && tail.is_empty()).then_some(Some(sign * (hour * 60 + minute) * 60))
}

// ---------------------------------------------------------------------------
// Layouts
// ---------------------------------------------------------------------------

/// Go reference-time tokens and their strftime directives.
const GO_TOKENS: &[(&str, &str)] = &[
    ("Z07:00", "%:z"),
    ("Z0700", "%z"),
    ("-07:00", "%:z"),
    ("-0700", "%z"),
    ("-07", "%z"),
    ("MST", "%Z"),
    ("2006", "%Y"),
    ("06", "%y"),
    ("January", "%B"),
    ("Jan", "%b"),
    ("01", "%m"),
    ("1", "%-m"),
    ("Monday", "%A"),
    ("Mon", "%a"),
    ("02", "%d"),
    ("_2", "%e"),
    ("2", "%-d"),
    ("15", "%H"),
    ("03", "%I"),
    ("3", "%-I"),
    ("PM", "%p"),
    ("pm", "%P"),
    ("04", "%M"),
    ("4", "%-M"),
    ("05", "%S"),
    ("5", "%-S"),
    (".000000000", "%N"),
    (".000000", "%f"),
    (".000", "%L"),
    (".0", "%1N"),
];

/// .NET custom format specifiers (most Cardigann definitions use these).
const DOTNET_TOKENS: &[(&str, &str)] = &[
    ("yyyy", "%Y"),
    ("yy", "%y"),
    ("MMMM", "%B"),
    ("MMM", "%b"),
    ("MM", "%m"),
    ("M", "%-m"),
    ("dddd", "%A"),
    ("ddd", "%a"),
    ("dd", "%d"),
    ("d", "%-d"),
    ("HH", "%H"),
    ("H", "%-H"),
    ("hh", "%I"),
    ("h", "%-I"),
    ("mm", "%M"),
    ("m", "%-M"),
    ("ss", "%S"),
    ("s", "%-S"),
    ("tt", "%p"),
    ("zzz", "%:z"),
    ("zz", "%z"),
    ("z", "%z"),
];

/// `go_layout_to_strftime/1`: a layout containing `yy` is .NET, anything
/// else Go; tokens are replaced left to right, longest first.
fn layout_to_strftime(layout: &str) -> String {
    let table = if layout.contains("yy") {
        DOTNET_TOKENS
    } else {
        GO_TOKENS
    };
    let mut tokens: Vec<&(&str, &str)> = table.iter().collect();
    tokens.sort_by_key(|(token, _)| std::cmp::Reverse(token.len()));
    let mut out = String::with_capacity(layout.len() * 2);
    let mut rest = layout;
    while let Some(c) = rest.chars().next() {
        if let Some((token, directive)) = tokens.iter().find(|(token, _)| rest.starts_with(token)) {
            out.push_str(directive);
            rest = &rest[token.len()..];
        } else {
            out.push(c);
            rest = &rest[c.len_utf8()..];
        }
    }
    out
}

enum Parse {
    Ok(Stamp),
    /// Elixir returned an error: try the next format.
    Fail,
    /// Elixir raised: the filter gives up.
    Crash,
}

fn parse_with_layout(value: &str, layout: &str, now: DateTime<Utc>) -> Parse {
    let Some(directives) = tokenize_strftime(&layout_to_strftime(layout)) else {
        return Parse::Fail;
    };
    if value.is_empty() {
        return Parse::Fail;
    }
    run(&directives, value, now)
}

// ---------------------------------------------------------------------------
// Directives
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Padding {
    Zeroes,
    None,
    Spaces,
}

/// How a numeric directive reads digits (`Helpers.integer/1`).
#[derive(Clone, Copy, Debug)]
enum Width {
    /// `Text.integer/0`: one or more digits.
    Any,
    /// `choice(fixed_integer(max) .. fixed_integer(min))`.
    Fixed { max: usize, min: usize },
}

#[derive(Clone, Copy, Debug)]
enum Field {
    Year4,
    Year2,
    Century,
    Month,
    Day,
    DayOfYear,
    WeekIso,
    WeekMon,
    WeekSun,
    Hour24,
    Hour12,
    Minute,
    Second,
}

impl Field {
    /// The parser's `satisfy/2` bounds.
    const fn accepts(self, n: u64) -> bool {
        match self {
            Self::Year4 => n > 0,
            Self::Year2 | Self::Century => true,
            Self::Month => n <= 12,
            Self::Day => n >= 1 && n <= 31,
            Self::DayOfYear => n >= 1 && n <= 366,
            Self::WeekIso => n <= 53,
            Self::WeekMon | Self::WeekSun => n <= 52,
            Self::Hour24 => n <= 24,
            Self::Hour12 => n >= 1 && n <= 12,
            Self::Minute => n <= 59,
            Self::Second => n <= 60,
        }
    }
}

#[derive(Clone, Debug)]
enum Directive {
    Literal(char),
    Int {
        field: Field,
        width: Width,
        skip_spaces: bool,
    },
    /// `%u`/`%w`: one digit, 1..7.
    Weekday,
    WeekdayName,
    MonthShort,
    MonthFull,
    /// `%p`/`%P`: `am`, `pm`, `AM` or `PM`.
    AmPm,
    /// `%r`'s `AM`/`PM`.
    AmPmUpper,
    /// `%f`: up to six digits.
    Micros,
    /// `%L`: up to three digits.
    Millis,
    /// `{ISO:Extended}`'s `.` and up to six digits, optional.
    SecFraction,
    SecEpoch {
        skip_spaces: bool,
    },
    ZName,
    ZOffs,
    ZOffsColon,
    ZOffsSec,
    /// `{RFC1123z}`'s literal `Z`.
    Zulu,
    /// `{RFC1123}`'s `either(zname, zoffs)`.
    ZNameOrOffs,
    /// `%r`: applied as one token.
    Kitchen(Vec<Self>),
    /// `%n`/`%t`: a literal directive Timex gives no parser.
    Broken,
}

fn forced(field: Field, size: usize, padding: Padding) -> Directive {
    let (width, skip_spaces) = match padding {
        Padding::Zeroes => (
            Width::Fixed {
                max: size,
                min: size,
            },
            false,
        ),
        Padding::None => (Width::Fixed { max: size, min: 1 }, false),
        Padding::Spaces => (Width::Fixed { max: size, min: 1 }, true),
    };
    Directive::Int {
        field,
        width,
        skip_spaces,
    }
}

const fn int(field: Field, width: Width) -> Directive {
    Directive::Int {
        field,
        width,
        skip_spaces: false,
    }
}

const fn fixed(n: usize) -> Width {
    Width::Fixed { max: n, min: n }
}

/// `Timex.Parse.DateTime.Tokenizers.Strftime.tokenize/1`.
fn tokenize_strftime(format: &str) -> Option<Vec<Directive>> {
    let mut out = Vec::new();
    let mut c = Cursor::new(format);
    while let Some(ch) = c.peek() {
        if ch != '%' {
            out.push(Directive::Literal(ch));
            c.bump();
            continue;
        }
        let start = c;
        c.bump();
        if let Some(directives) = strftime_directive(&mut c) {
            out.extend(directives);
        } else {
            c = start;
            c.bump();
            c.literal('%')?;
            out.push(Directive::Literal('%'));
        }
    }
    let has_directive = out
        .iter()
        .any(|d| !matches!(d, Directive::Literal(_) | Directive::Broken));
    has_directive.then_some(out)
}

/// One `%<flag><width><modifier><directive>` after the `%`.
fn strftime_directive(c: &mut Cursor<'_>) -> Option<Vec<Directive>> {
    let flag = match c.peek() {
        Some('-') => Some(Padding::None),
        Some('0') => Some(Padding::Zeroes),
        Some('_') => Some(Padding::Spaces),
        _ => None,
    };
    if flag.is_some() {
        c.bump();
    }
    // A minimum width is accepted and ignored by every directive the
    // tokenizer forces a width on; the others have no use for it.
    c.take_while(|ch| ch.is_ascii_digit());
    if matches!(c.peek(), Some('E' | 'O')) {
        c.bump();
    }
    let padding = flag.unwrap_or(Padding::Zeroes);
    let spaced = flag.unwrap_or(Padding::Spaces);
    let rest = c.rest();
    let (directive, len) = if rest.starts_with("::z") {
        ("::z", 3)
    } else if rest.starts_with(":z") {
        (":z", 2)
    } else {
        let d = rest.chars().next()?;
        (&rest[..d.len_utf8()], d.len_utf8())
    };
    let list = match directive {
        "Y" | "G" => vec![forced(Field::Year4, 4, padding)],
        "y" | "g" => vec![forced(Field::Year2, 2, padding)],
        "C" => vec![forced(Field::Century, 2, padding)],
        "m" => vec![forced(Field::Month, 2, padding)],
        "B" => vec![Directive::MonthFull],
        "b" | "h" => vec![Directive::MonthShort],
        "d" => vec![forced(Field::Day, 2, padding)],
        "e" => vec![forced(Field::Day, 2, spaced)],
        "j" => vec![forced(Field::DayOfYear, 3, padding)],
        "u" | "w" => vec![Directive::Weekday],
        "a" | "A" => vec![Directive::WeekdayName],
        "V" => vec![forced(Field::WeekIso, 2, padding)],
        "W" => vec![forced(Field::WeekMon, 2, padding)],
        "U" => vec![forced(Field::WeekSun, 2, padding)],
        "H" => vec![forced(Field::Hour24, 2, padding)],
        "k" => vec![forced(Field::Hour24, 2, spaced)],
        "I" => vec![forced(Field::Hour12, 2, padding)],
        "l" => vec![forced(Field::Hour12, 2, spaced)],
        "M" => vec![forced(Field::Minute, 2, padding)],
        "S" => vec![forced(Field::Second, 2, padding)],
        "s" => vec![Directive::SecEpoch {
            skip_spaces: flag == Some(Padding::Spaces),
        }],
        "P" | "p" => vec![Directive::AmPm],
        "f" => vec![Directive::Micros],
        "L" => vec![Directive::Millis],
        "Z" => vec![Directive::ZName],
        "z" => vec![Directive::ZOffs],
        ":z" => vec![Directive::ZOffsColon],
        "::z" => vec![Directive::ZOffsSec],
        "n" | "t" => vec![Directive::Broken],
        _ => composite_directive(directive, flag)?,
    };
    c.advance(len);
    Some(list)
}

/// A directive that stands for a whole date or time, such as `%F` or `%T`.
fn composite_directive(directive: &str, flag: Option<Padding>) -> Option<Vec<Directive>> {
    let any = Width::Any;
    let list = match directive {
        "D" => vec![
            int(Field::Month, fixed(2)),
            int(Field::Day, fixed(2)),
            int(Field::Year2, fixed(2)),
        ],
        "F" => vec![
            int(Field::Year4, fixed(4)),
            Directive::Literal('-'),
            int(Field::Month, fixed(2)),
            Directive::Literal('-'),
            int(Field::Day, fixed(2)),
        ],
        "R" | "T" => {
            let mut list = vec![
                int(Field::Hour24, any),
                Directive::Literal(':'),
                int(Field::Minute, any),
            ];
            if directive == "T" {
                list.extend([Directive::Literal(':'), int(Field::Second, any)]);
            }
            list
        }
        "r" => {
            let (width, skip_spaces) = match flag {
                Some(Padding::None) => (fixed(1), false),
                Some(Padding::Spaces) => (any, true),
                _ => (any, false),
            };
            let num = |field| Directive::Int {
                field,
                width,
                skip_spaces,
            };
            vec![Directive::Kitchen(vec![
                num(Field::Hour12),
                Directive::Literal(':'),
                num(Field::Minute),
                Directive::Literal(':'),
                num(Field::Second),
                Directive::Literal(' '),
                Directive::AmPmUpper,
            ])]
        }
        "v" => vec![
            Directive::Int {
                field: Field::Day,
                width: Width::Fixed { max: 2, min: 1 },
                skip_spaces: true,
            },
            Directive::Literal('-'),
            Directive::MonthShort,
            Directive::Literal('-'),
            int(Field::Year4, Width::Fixed { max: 4, min: 1 }),
        ],
        _ => return None,
    };
    Some(list)
}

// ---------------------------------------------------------------------------
// Parsing and applying tokens
// ---------------------------------------------------------------------------

#[derive(Clone, Debug)]
enum Token {
    Field(Field, u64),
    Weekday(u32),
    /// `true` for PM.
    AmPm(bool),
    Fraction(u32, u8),
    Epoch(u64),
    Zone(ZoneToken),
    Kitchen(Vec<Self>),
}

#[derive(Clone, Debug)]
enum ZoneToken {
    /// A zone name (or an offset `either(zname, zoffs)` read as a name).
    Name(String),
    /// `%z`: `+h`, `+hh`, `+hhh` or `+hhhh` as read.
    Offs(String),
    Colon(String),
    Sec(String),
}

/// Parse the whole input with `directives` and apply the tokens.
fn run(directives: &[Directive], input: &str, now: DateTime<Utc>) -> Parse {
    let mut c = Cursor::new(input);
    let mut tokens = Vec::new();
    for directive in directives {
        match parse_directive(directive, &mut c) {
            Ok(Some(token)) => tokens.push(token),
            Ok(None) => {}
            Err(outcome) => return outcome,
        }
    }
    if !c.at_end() {
        return Parse::Fail;
    }
    apply_tokens(tokens, now)
}

#[expect(clippy::too_many_lines, reason = "one long step-by-step flow")]
fn parse_directive(directive: &Directive, c: &mut Cursor<'_>) -> Result<Option<Token>, Parse> {
    let fail = Err(Parse::Fail);
    let token = match directive {
        Directive::Literal(ch) => {
            if c.literal(*ch).is_none() {
                return fail;
            }
            return Ok(None);
        }
        Directive::Broken => return Err(Parse::Crash),
        Directive::Int {
            field,
            width,
            skip_spaces,
        } => {
            if *skip_spaces {
                // `skip(spaces())`: optional.
                c.take_while(|ch| ch == ' ');
            }
            match read_int(c, *width) {
                Some(n) if field.accepts(n) => Token::Field(*field, n),
                _ => return fail,
            }
        }
        Directive::Weekday => match c.digits(1, 1) {
            Some(n) if (1..=7).contains(&n) => Token::Weekday(n),
            _ => return fail,
        },
        Directive::WeekdayName => {
            let word = c.take_while(char::is_alphabetic);
            if word.is_empty() || weekday_from_name(&word.to_lowercase()).is_none() {
                return fail;
            }
            return Ok(None);
        }
        Directive::MonthShort | Directive::MonthFull => {
            let word = c.take_while(char::is_alphabetic);
            let names = if matches!(directive, Directive::MonthShort) {
                MONTHS_SHORT
            } else {
                MONTHS_FULL
            };
            match names.iter().position(|m| *m == word) {
                Some(i) => Token::Field(Field::Month, i as u64 + 1),
                None => return fail,
            }
        }
        Directive::AmPm | Directive::AmPmUpper => {
            let word = c.take_while(|ch| ch.is_ascii_alphanumeric() || ch == '_');
            let accepted: &[&str] = if matches!(directive, Directive::AmPm) {
                &["am", "pm", "AM", "PM"]
            } else {
                &["AM", "PM"]
            };
            if !accepted.contains(&word) {
                return fail;
            }
            Token::AmPm(word.eq_ignore_ascii_case("pm"))
        }
        Directive::Micros => match c.digits_str(1, 6) {
            Some(digits) => {
                let (micro, precision) = parse_microseconds(digits);
                Token::Fraction(micro, precision)
            }
            None => return fail,
        },
        Directive::Millis => match c.digits_str(1, 3) {
            Some(digits) => {
                let ms: u32 = digits.parse().unwrap_or(0);
                let (micro, precision) = construct_microseconds(ms * 1000);
                Token::Fraction(micro, precision)
            }
            None => return fail,
        },
        Directive::SecFraction => {
            let start = *c;
            if !c.eat('.') {
                return Ok(None);
            }
            let Some(digits) = c.digits_str(1, 6) else {
                *c = start;
                return Ok(None);
            };
            let precision = u8::try_from(digits.len()).unwrap_or(6);
            let n: u32 = digits.parse().unwrap_or(0) * 10_u32.pow(6 - u32::from(precision));
            if n == 0 {
                Token::Fraction(0, 0)
            } else {
                Token::Fraction(n, precision)
            }
        }
        Directive::SecEpoch { skip_spaces } => {
            if *skip_spaces {
                // `skip(spaces())`: optional.
                c.take_while(|ch| ch == ' ');
            }
            match read_int(c, Width::Any) {
                Some(n) => Token::Epoch(n),
                None => return fail,
            }
        }
        Directive::ZName => match take_zname(c) {
            Some(name) => Token::Zone(ZoneToken::Name(name)),
            None => return fail,
        },
        Directive::ZOffs => match take_zoffs(c) {
            Some(value) => Token::Zone(ZoneToken::Offs(value)),
            None => return fail,
        },
        Directive::ZOffsColon | Directive::ZOffsSec => {
            let start = c.pos;
            let ok = c.sign().is_some()
                && c.digits(1, 1).is_some()
                && {
                    c.digits(1, 1);
                    true
                }
                && c.literal(':').is_some()
                && c.digits(2, 2).is_some()
                && (matches!(directive, Directive::ZOffsColon)
                    || (c.literal(':').is_some() && c.digits(2, 2).is_some()));
            if !ok {
                return fail;
            }
            let value = c.s[start..c.pos].to_owned();
            if matches!(directive, Directive::ZOffsColon) {
                Token::Zone(ZoneToken::Colon(value))
            } else {
                Token::Zone(ZoneToken::Sec(value))
            }
        }
        Directive::Zulu => {
            if c.literal('Z').is_none() {
                return fail;
            }
            Token::Zone(ZoneToken::Name("Etc/UTC".to_owned()))
        }
        Directive::ZNameOrOffs => {
            if let Some(name) = take_zname(c) {
                Token::Zone(ZoneToken::Name(name))
            } else if let Some(value) = take_zoffs(c) {
                Token::Zone(ZoneToken::Offs(value))
            } else {
                return fail;
            }
        }
        Directive::Kitchen(parts) => {
            let mut tokens = Vec::new();
            for part in parts {
                if let Some(token) = parse_directive(part, c)? {
                    tokens.push(token);
                }
            }
            Token::Kitchen(tokens)
        }
    };
    Ok(Some(token))
}

fn read_int(c: &mut Cursor<'_>, width: Width) -> Option<u64> {
    let digits = match width {
        Width::Any => {
            let digits = c.take_while(|ch| ch.is_ascii_digit());
            (!digits.is_empty()).then_some(digits)?
        }
        Width::Fixed { max, min } => c.fixed_digits(max, min)?,
    };
    digits.parse().ok()
}

/// `zname`: `word_of(~r/[\/\w_\-\:]/)`.
fn take_zname(c: &mut Cursor<'_>) -> Option<String> {
    let name = c.take_while(|ch| ch.is_ascii_alphanumeric() || matches!(ch, '_' | '/' | '-' | ':'));
    (!name.is_empty()).then(|| name.to_owned())
}

/// `zoffs`: a sign, one digit and up to three more.
fn take_zoffs(c: &mut Cursor<'_>) -> Option<String> {
    let start = *c;
    c.sign()?;
    if c.digits(1, 1).is_none() {
        *c = start;
        return None;
    }
    for _ in 0..3 {
        c.digits(1, 1);
    }
    Some(start.s[start.pos..c.pos].to_owned())
}

/// `Helpers.parse_microseconds/1`.
fn parse_microseconds(digits: &str) -> (u32, u8) {
    let width = digits.len();
    let significant = digits.trim_end_matches('0').len();
    if significant == 0 {
        return (0, u8::try_from(width).unwrap_or(6));
    }
    let precision = u8::try_from(significant.min(6)).unwrap_or(6);
    let n: u32 = digits.trim_matches('0').parse().unwrap_or(0);
    (n * 10_u32.pow(6 - u32::from(precision)), precision)
}

/// `construct_microseconds(n, -1)`: precision from the trailing zeros.
fn construct_microseconds(n: u32) -> (u32, u8) {
    if n == 0 {
        return (0, 0);
    }
    let text = n.to_string();
    let trailing = text.len() - text.trim_end_matches('0').len();
    (
        n,
        u8::try_from(6_usize.saturating_sub(trailing)).unwrap_or(0),
    )
}

/// Parser state: the wall fields, and the zone once one applies.
#[derive(Clone, Copy, Debug)]
struct State {
    wall: Wall,
    zone: Option<Zoned>,
}

#[derive(Clone, Copy, Debug)]
struct Zoned {
    rule: ZoneRule,
    offset: i32,
}

/// `do_parse/3` and `apply_directives/3`: tokens in input order, zones last.
fn apply_tokens(tokens: Vec<Token>, now: DateTime<Utc>) -> Parse {
    let (zones, others): (Vec<_>, Vec<_>) = tokens
        .into_iter()
        .partition(|token| matches!(token, Token::Zone(_)));
    let mut state = State {
        wall: Wall::EMPTY,
        zone: None,
    };
    for token in others.into_iter().chain(zones) {
        match apply_token(state, token, now) {
            Ok(next) => state = next,
            Err(outcome) => return outcome,
        }
    }
    if state.wall.naive().is_none() {
        return Parse::Fail;
    }
    Parse::Ok(Stamp {
        wall: state.wall,
        zone: state.zone.map_or(StampZone::Utc, |z| z.stamp_zone()),
    })
}

fn apply_token(mut state: State, token: Token, now: DateTime<Utc>) -> Result<State, Parse> {
    let fail = Err(Parse::Fail);
    let w = &mut state.wall;
    match token {
        Token::Field(field, n) => {
            let Ok(v) = u32::try_from(n) else {
                return fail;
            };
            match field {
                Field::Year4 => w.year = i32::try_from(v).map_err(|_| Parse::Fail)?,
                Field::Year2 => {
                    w.year = i32::try_from(v).map_err(|_| Parse::Fail)?
                        + (century(now.year()) - 1) * 100;
                }
                Field::Century => {
                    let shift =
                        (i32::try_from(v).map_err(|_| Parse::Fail)? - century(w.year)) * 100;
                    w.year += shift;
                }
                Field::Month => w.month = v,
                Field::Day => w.day = v,
                // Timex has no rule for the `day_of_year` token.
                Field::DayOfYear => return fail,
                Field::WeekIso => return iso_week(state, v),
                Field::WeekMon => return week_of_year(state, v, Weekday::Mon),
                Field::WeekSun => return week_of_year(state, v, Weekday::Sun),
                Field::Hour24 | Field::Hour12 => w.hour = v,
                Field::Minute => w.minute = v,
                Field::Second if v == 60 => return shift_minute(state),
                Field::Second => w.second = v,
            }
        }
        Token::Weekday(n) => {
            let Some(date) = w.date() else {
                return Err(Parse::Crash);
            };
            let current = date.weekday().number_from_monday();
            return shift_days(state, i64::from(n) - i64::from(current));
        }
        Token::AmPm(pm) => {
            if w.hour == 24 || (w.hour == 12 && !pm) {
                w.hour = 0;
            } else if (1..=11).contains(&w.hour) && pm {
                w.hour += 12;
            }
        }
        Token::Fraction(micro, precision) => {
            w.micro = micro;
            w.precision = precision;
        }
        Token::Epoch(seconds) => {
            let stamp = i64::try_from(seconds)
                .ok()
                .and_then(Stamp::from_unix)
                .ok_or(Parse::Crash)?;
            state.wall = stamp.wall;
            state.zone = Some(Zoned {
                rule: ZoneRule::Utc,
                offset: 0,
            });
        }
        Token::Kitchen(parts) => {
            let mut inner = state;
            if inner.zone.is_none() && inner.wall == Wall::EMPTY {
                inner.wall = inner.wall.with_date(now.date_naive());
            }
            for part in parts {
                inner = apply_token(inner, part, now)?;
            }
            if inner.wall.naive().is_none() {
                return fail;
            }
            inner.wall.micro = 0;
            inner.wall.precision = 0;
            return Ok(inner);
        }
        Token::Zone(zone) => return apply_zone(state, &zone),
    }
    Ok(state)
}

/// `Timex.century/1`.
const fn century(year: i32) -> i32 {
    let base = year / 100;
    if year % 100 == 0 { base } else { base + 1 }
}

/// `Timex.shift(date, minutes: 1)` for a 60th second: through `DateTime.add`
/// in microseconds, so the precision becomes six.
fn shift_minute(mut state: State) -> Result<State, Parse> {
    let naive = state.wall.naive().ok_or(Parse::Fail)?;
    let shifted = naive + Duration::minutes(1);
    if shifted.year() > 9999 {
        return Err(Parse::Fail);
    }
    state.wall = Wall::from_naive(shifted, state.wall.micro, 6);
    if let Some(zoned) = state.zone {
        state.zone = Some(Zoned {
            offset: zoned
                .rule
                .offset_at_utc(shifted - Duration::seconds(i64::from(zoned.offset))),
            ..zoned
        });
    }
    Ok(state)
}

/// `Timex.shift(date, days: n)`: refuses to go below year 0.
fn shift_days(mut state: State, days: i64) -> Result<State, Parse> {
    let date = state.wall.date().ok_or(Parse::Crash)?;
    let shifted = date
        .checked_add_signed(Duration::days(days))
        .ok_or(Parse::Fail)?;
    if shifted.year() < 0 {
        return Err(Parse::Fail);
    }
    state.wall = state.wall.with_date(shifted);
    Ok(state)
}

/// `shift_to_week_of_year(:iso, date, n)`.
fn iso_week(mut state: State, week: u32) -> Result<State, Parse> {
    let year = state.wall.year;
    let dow = |month, day| {
        NaiveDate::from_ymd_opt(year, month, day)
            .map(|d| i64::from(d.weekday().number_from_monday()))
    };
    let (jan1, jan4) = (
        dow(1, 1).ok_or(Parse::Crash)?,
        dow(1, 4).ok_or(Parse::Crash)?,
    );
    let ordinal = i64::from(week) * 7 + jan1 - (jan4 + 3);
    let date = u32::try_from(ordinal)
        .ok()
        .filter(|_| year >= 0)
        .and_then(|ordinal| NaiveDate::from_yo_opt(year, ordinal))
        .ok_or(Parse::Crash)?;
    let monday = date - Duration::days(i64::from(date.weekday().num_days_from_monday()));
    state.wall = state.wall.with_date(monday);
    Ok(state)
}

/// `shift_to_week_of_year(:monday | :sunday, date, n)`.
fn week_of_year(mut state: State, week: u32, start: Weekday) -> Result<State, Parse> {
    let new_year = NaiveDate::from_ymd_opt(state.wall.year, 1, 1).ok_or(Parse::Crash)?;
    let back = i64::from(new_year.weekday().days_since(start));
    let week_start = new_year - Duration::days(back);
    let mut day_num = i64::from(week) * 7;
    if week_start < new_year {
        let last = NaiveDate::from_ymd_opt(week_start.year(), 12, 31).ok_or(Parse::Crash)?;
        day_num += i64::from(last.ordinal()) - i64::from(week_start.ordinal());
    }
    state.wall.month = 1;
    state.wall.day = 1;
    shift_days(state, day_num)
}

// ---------------------------------------------------------------------------
// Zones
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, Debug)]
enum ZoneRule {
    /// `Etc/UTC`.
    Utc,
    /// A fixed offset in seconds (`Etc/UTC+3`, a POSIX zone's standard time).
    Fixed(i32),
    Tz(Tz),
}

impl ZoneRule {
    /// The offset for a wall time; `None` in a gap or an overlap.
    fn offset_for_wall(self, naive: NaiveDateTime) -> Option<i32> {
        match self {
            Self::Utc => Some(0),
            Self::Fixed(offset) => Some(offset),
            Self::Tz(tz) => match tz.from_local_datetime(&naive) {
                chrono::LocalResult::Single(dt) => Some(dt.offset().fix().local_minus_utc()),
                _ => None,
            },
        }
    }

    fn offset_at_utc(self, utc: NaiveDateTime) -> i32 {
        match self {
            Self::Utc => 0,
            Self::Fixed(offset) => offset,
            Self::Tz(tz) => tz.offset_from_utc_datetime(&utc).fix().local_minus_utc(),
        }
    }
}

impl Zoned {
    const fn stamp_zone(self) -> StampZone {
        match self.rule {
            ZoneRule::Utc => StampZone::Utc,
            _ => StampZone::Offset(self.offset),
        }
    }
}

/// The `:zoffs`/`:zname`/`:zoffs_colon`/`:zoffs_sec` rules: validate the
/// date, resolve the zone, then put the wall time in it (or convert an
/// already zoned time).
fn apply_zone(mut state: State, zone: &ZoneToken) -> Result<State, Parse> {
    let naive = state.wall.naive().ok_or(Parse::Fail)?;
    let name = match zone {
        ZoneToken::Name(name) => name.as_str(),
        ZoneToken::Offs(value) if matches!(value.len(), 3 | 5) => value.as_str(),
        ZoneToken::Colon(value) if value.len() == 6 => value.as_str(),
        ZoneToken::Sec(value) if value.len() == 9 => value.as_str(),
        _ => return Err(Parse::Fail),
    };
    let rule = resolve_zone(name)?;
    let offset = match state.zone {
        None => rule.offset_for_wall(naive).ok_or_else(|| {
            // Elixir errors in a gap and raises on an overlap.
            if matches!(rule, ZoneRule::Tz(tz) if matches!(tz.from_local_datetime(&naive), chrono::LocalResult::Ambiguous(..))) {
                Parse::Crash
            } else {
                Parse::Fail
            }
        })?,
        Some(current) => {
            let utc = naive - Duration::seconds(i64::from(current.offset));
            let offset = rule.offset_at_utc(utc);
            let wall = utc + Duration::seconds(i64::from(offset));
            state.wall = Wall::from_naive(wall, state.wall.micro, state.wall.precision);
            offset
        }
    };
    state.zone = Some(Zoned { rule, offset });
    Ok(state)
}

/// `Timex.Timezone.name_of/1` followed by `get/2`. `Err(Crash)` where Timex
/// raises.
fn resolve_zone(name: &str) -> Result<ZoneRule, Parse> {
    match name {
        "Etc/UTC" | "GMT" | "UTC" | "UT" | "Z" => return Ok(ZoneRule::Utc),
        "A" => return utc_offset('+', "1"),
        "M" => return utc_offset('+', "12"),
        "N" => return utc_offset('-', "1"),
        "Y" => return utc_offset('-', "12"),
        "" => return Err(Parse::Fail),
        // Names come from `[\/\w_\-\:]+` or digits: always ASCII.
        _ if !name.is_ascii() => return Err(Parse::Fail),
        _ => {}
    }
    if let Some(sign) = name.chars().next().filter(|c| matches!(c, '+' | '-')) {
        if let Some(offset) = signed_offset_name(&name[1..]) {
            return utc_offset(sign, &offset);
        }
    }
    if let Some(rest) = name.strip_prefix("Etc/UTC") {
        return resolve_zone(rest);
    }
    if let Some(rest) = name.strip_prefix("Etc/GMT") {
        // `name_of("GMT" <> rest)` flips an `Etc/UTC±` result to `Etc/GMT∓`,
        // and the time zone database resolves that name through `name_of`
        // again, flipping it back: `Etc/GMT-3` ends up at -03:00.
        let gmt = format!("GMT{rest}");
        if let Some((sign, offset)) = gmt_offset_name(&gmt) {
            return utc_offset(sign, &offset);
        }
        return resolve_zone(&gmt);
    }
    if let Some((sign, offset)) = gmt_offset_name(name) {
        return utc_offset(sign, &offset);
    }
    if let Ok(tz) = Tz::from_str(name) {
        return Ok(ZoneRule::Tz(tz));
    }
    posix_zone(name)
}

/// The `<<sign, ...>>` clauses of `name_of/1`: the offset text after the sign
/// that `Etc/UTC<sign>` gets, `"00:00"` for UTC.
fn signed_offset_name(rest: &str) -> Option<String> {
    let b = rest.as_bytes();
    let s = |r: std::ops::Range<usize>| rest.get(r);
    match b.len() {
        5 if rest == "00:00" => Some("0".to_owned()),
        5 if &rest[2..] == ":00" => s(0..2).map(str::to_owned),
        4 if rest.get(1..) == Some(":00") => s(0..1).map(str::to_owned),
        5 if b[2] == b':' => Some(rest.to_owned()),
        4 if b[1] == b':' => Some(rest.to_owned()),
        8 if b[2] == b':' && b[5] == b':' => Some(rest.to_owned()),
        7 if b[1] == b':' && b[4] == b':' => Some(rest.to_owned()),
        4 => Some(format!("{}:{}", s(0..2)?, s(2..4)?)),
        3 => Some(format!("{}:{}", s(0..1)?, s(1..3)?)),
        2 => Some(rest.to_owned()),
        1 if b[0].is_ascii_digit() => Some(rest.to_owned()),
        _ => None,
    }
}

/// The `"GMT" <> sign <> ...` clauses of `name_of/1`.
fn gmt_offset_name(name: &str) -> Option<(char, String)> {
    let rest = name.strip_prefix("GMT")?;
    let sign = rest.chars().next().filter(|c| matches!(c, '+' | '-'))?;
    let r = &rest[1..];
    let b = r.as_bytes();
    let offset = match b.len() {
        1 | 2 => r.to_owned(),
        5 if b[2] == b':' => r.to_owned(),
        4 if b[1] == b':' => r.to_owned(),
        4 => format!("{}:{}", r.get(0..2)?, r.get(2..4)?),
        3 => format!("{}:{}", r.get(0..1)?, r.get(1..3)?),
        _ => return None,
    };
    Some((sign, offset))
}

/// `get_utc_info/4` for `Etc/UTC<sign><offset>`.
fn utc_offset(sign: char, offset: &str) -> Result<ZoneRule, Parse> {
    let seconds = utc_offset_seconds(offset)?;
    if seconds / 3600 == 0 && seconds % 3600 / 60 == 0 {
        return Ok(ZoneRule::Utc);
    }
    let seconds = i32::try_from(seconds).map_err(|_| Parse::Fail)?;
    Ok(ZoneRule::Fixed(if sign == '-' {
        -seconds
    } else {
        seconds
    }))
}

/// `Timex.Timezone.parse_offset/1`: `h`, `hh`, `hh:mm`, `h:mm`,
/// `hh:mm:ss` or `h:mm:ss`, each part read with `Integer.parse/1`.
fn utc_offset_seconds(offset: &str) -> Result<i64, Parse> {
    let b = offset.as_bytes();
    let parts: Vec<&str> = match b.len() {
        1 if b[0].is_ascii_digit() => vec![offset],
        // `parse_offset/1` has no clause for one non-digit byte.
        1 => return Err(Parse::Crash),
        2 => vec![offset],
        4 | 5 if b[b.len() - 3] == b':' => vec![&offset[..b.len() - 3], &offset[b.len() - 2..]],
        7 | 8 if b[b.len() - 3] == b':' && b[b.len() - 6] == b':' => vec![
            &offset[..b.len() - 6],
            &offset[b.len() - 5..b.len() - 3],
            &offset[b.len() - 2..],
        ],
        _ => return Err(Parse::Crash),
    };
    let mut total = 0_i64;
    for (part, unit) in parts.iter().zip([3600, 60, 1]) {
        total += elixir_integer_parse(part).ok_or(Parse::Fail)? * unit;
    }
    Ok(total)
}

/// `Integer.parse/1`: an optional sign and digits, ignoring the rest.
fn elixir_integer_parse(text: &str) -> Option<i64> {
    let (sign, digits) = match text.as_bytes().first()? {
        b'-' => (-1, &text[1..]),
        b'+' => (1, &text[1..]),
        _ => (1, text),
    };
    let len = digits.bytes().take_while(u8::is_ascii_digit).count();
    (len > 0).then(|| digits[..len].parse::<i64>().ok().map(|n| sign * n))?
}

/// `lookup_posix/1` and `get_info/3` for a POSIX TZ string without rules:
/// `STD offset DST [offset]`. Timex rebuilds its name from the parsed
/// offsets, so a standard-only zone never resolves and a zone with minutes
/// in an offset raises; the standard offset always applies.
fn posix_zone(name: &str) -> Result<ZoneRule, Parse> {
    let fail = Err(Parse::Fail);
    let mut c = Cursor::new(name);
    let std = c.take_while(|ch| ch.is_ascii_alphabetic());
    if std.len() < 3 {
        return fail;
    }
    let std_offset = match posix_offset(&mut c)? {
        Some(offset) => offset,
        None if c.at_end() => return fail,
        None => 0,
    };
    let dst = c.take_while(|ch| ch.is_ascii_alphabetic());
    if dst.len() < 3 {
        return fail;
    }
    let dst_offset = if c.at_end() {
        None
    } else {
        match posix_offset(&mut c)? {
            Some(offset) if c.at_end() => Some(offset),
            _ => return fail,
        }
    };
    let std_text = posix_offset_text(std_offset)?;
    let rebuilt = match dst_offset {
        None => format!("{std}{std_text}{dst}"),
        Some(dst_offset) if std_offset - dst_offset == 3600 => format!("{std}{std_text}{dst}"),
        Some(dst_offset) => format!("{std}{std_text}{dst}{}", posix_offset_text(dst_offset)?),
    };
    if let Ok(tz) = Tz::from_str(&rebuilt) {
        return Ok(ZoneRule::Tz(tz));
    }
    // The rebuilt name parses back to the standard offset in whole hours.
    let hours = -((-std_offset) / 3600);
    Ok(ZoneRule::Fixed(
        i32::try_from(hours * 3600).map_err(|_| Parse::Fail)?,
    ))
}

/// Parsed POSIX offset in seconds east of UTC (`Ok(None)` when no number).
fn posix_offset(c: &mut Cursor<'_>) -> Result<Option<i64>, Parse> {
    let sign = match c.peek() {
        Some('-') => {
            c.bump();
            1
        }
        Some('+') => {
            c.bump();
            -1
        }
        _ => -1,
    };
    let Some(hour) = c.unsigned() else {
        return Ok(None);
    };
    if hour > 24 {
        return Err(Parse::Fail);
    }
    let mut minute = 0;
    let mut second = 0;
    let after_hour = *c;
    if c.eat(':') {
        let after_colon = *c;
        match c.unsigned() {
            Some(m) if m < 60 => {
                minute = m;
                if c.eat(':') {
                    let after_colon2 = *c;
                    match c.unsigned() {
                        Some(s) if s < 60 => second = s,
                        _ => *c = after_colon2,
                    }
                }
            }
            _ => *c = after_colon,
        }
    } else {
        *c = after_hour;
    }
    if hour == 24 {
        // `Timex.Time.new!/3` raises on hour 24.
        return Err(Parse::Crash);
    }
    Ok(Some(sign * (hour * 3600 + minute * 60 + second)))
}

/// The private `to_offset/1` used to rebuild the zone name.
fn posix_offset_text(offset: i64) -> Result<String, Parse> {
    if offset == 0 {
        return Ok("0".to_owned());
    }
    let n = -offset;
    let minutes = (n % 3600) / 60;
    if minutes != 0 {
        // `String.pad_leading/3` on an integer raises.
        return Err(Parse::Crash);
    }
    Ok((n / 3600).to_string())
}

// ---------------------------------------------------------------------------
// fuzzytime's fixed formats
// ---------------------------------------------------------------------------

const MONTHS_SHORT: [&str; 12] = [
    "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
];
const MONTHS_FULL: [&str; 12] = [
    "January",
    "February",
    "March",
    "April",
    "May",
    "June",
    "July",
    "August",
    "September",
    "October",
    "November",
    "December",
];

fn weekday_from_name(lower: &str) -> Option<u32> {
    Some(match lower {
        "mon" | "monday" => 1,
        "tue" | "tuesday" => 2,
        "wed" | "wednesday" => 3,
        "thu" | "thursday" => 4,
        "fri" | "friday" => 5,
        "sat" | "saturday" => 6,
        "sun" | "sunday" => 7,
        _ => return None,
    })
}

/// `try_common_date_formats/1`.
fn common_date_formats(input: &str, now: DateTime<Utc>) -> Option<Stamp> {
    if input.is_empty() {
        return None;
    }
    for zone in [Directive::Zulu, Directive::ZNameOrOffs] {
        match run(&rfc1123(zone), input, now) {
            Parse::Ok(stamp) => return Some(stamp),
            Parse::Crash => return None,
            Parse::Fail => {}
        }
    }
    // `{RFC3339}`, `{ISO:Extended}` and `{ISO:Extended:Z}` all take Timex's
    // ISO 8601 parser.
    match timex_iso8601(input) {
        Parse::Ok(stamp) => return Some(stamp),
        Parse::Crash => return None,
        Parse::Fail => {}
    }
    for format in default_formats() {
        match run(&format, input, now) {
            Parse::Ok(stamp) => return Some(stamp),
            Parse::Crash => return None,
            Parse::Fail => {}
        }
    }
    None
}

fn rfc1123(zone: Directive) -> Vec<Directive> {
    let lit = Directive::Literal;
    vec![
        Directive::WeekdayName,
        lit(','),
        lit(' '),
        int(Field::Day, Width::Fixed { max: 2, min: 1 }),
        lit(' '),
        Directive::MonthShort,
        lit(' '),
        int(Field::Year4, Width::Fixed { max: 4, min: 1 }),
        lit(' '),
        int(Field::Hour24, fixed(2)),
        lit(':'),
        int(Field::Minute, fixed(2)),
        lit(':'),
        int(Field::Second, fixed(2)),
        Directive::SecFraction,
        lit(' '),
        zone,
    ]
}

/// The default-tokenizer formats, in order: `{YYYY}-{0M}-{0D} {h24}:{0m}:{0s}`,
/// the same with `T`, `{0D}/{0M}/{YYYY} ...`, `{0M}/{0D}/{YYYY} ...`,
/// `{0D} {Mshort} {YYYY} ...`, `{0D}-{Mshort}-{YYYY} ...` and
/// `{YYYY}-{0M}-{0D}`.
fn default_formats() -> Vec<Vec<Directive>> {
    let lit = Directive::Literal;
    let year = || int(Field::Year4, Width::Fixed { max: 4, min: 1 });
    let month = || int(Field::Month, fixed(2));
    let day = || int(Field::Day, fixed(2));
    let clock = || {
        vec![
            int(Field::Hour24, fixed(2)),
            lit(':'),
            int(Field::Minute, fixed(2)),
            lit(':'),
            int(Field::Second, fixed(2)),
        ]
    };
    let iso_date = || vec![year(), lit('-'), month(), lit('-'), day()];
    let with_clock = |mut date: Vec<Directive>, sep: char| {
        date.push(lit(sep));
        date.extend(clock());
        date
    };
    vec![
        with_clock(iso_date(), ' '),
        with_clock(iso_date(), 'T'),
        with_clock(vec![day(), lit('/'), month(), lit('/'), year()], ' '),
        with_clock(vec![month(), lit('/'), day(), lit('/'), year()], ' '),
        with_clock(
            vec![day(), lit(' '), Directive::MonthShort, lit(' '), year()],
            ' ',
        ),
        with_clock(
            vec![day(), lit('-'), Directive::MonthShort, lit('-'), year()],
            ' ',
        ),
        iso_date(),
    ]
}

/// `Timex.Parse.DateTime.Parsers.ISO8601Extended` as `do_parse/3` uses it:
/// minutes, seconds and the offset optional, anything after them ignored.
fn timex_iso8601(input: &str) -> Parse {
    let fail = Parse::Fail;
    let b = input.as_bytes();
    let digit = |i: usize| {
        b.get(i)
            .filter(|c| c.is_ascii_digit())
            .map(|c| u32::from(c - b'0'))
    };
    let in_range = |i: usize, hi: u8| b.get(i).is_some_and(|c| (b'0'..=hi).contains(c));
    let two = |i: usize| Some(digit(i)? * 10 + digit(i + 1)?);
    let (Some(y1), Some(y2), Some(y3), Some(y4)) = (digit(0), digit(1), digit(2), digit(3)) else {
        return fail;
    };
    if b.get(4) != Some(&b'-')
        || !in_range(5, b'1')
        || b.get(7) != Some(&b'-')
        || !in_range(8, b'3')
    {
        return fail;
    }
    let (Some(month), Some(day)) = (two(5), two(8)) else {
        return fail;
    };
    if !matches!(b.get(10), Some(b'T' | b' '))
        || !(1..=12).contains(&month)
        || !(1..=31).contains(&day)
    {
        return fail;
    }
    let year = i32::try_from(y1 * 1000 + y2 * 100 + y3 * 10 + y4).unwrap_or(0);
    let mut wall = Wall {
        year,
        month,
        day,
        ..Wall::EMPTY
    };
    let Some(hour) = two(11).filter(|_| in_range(11, b'2')).filter(|h| *h <= 24) else {
        return fail;
    };
    wall.hour = hour;
    let mut pos = 13;
    if b.get(pos) == Some(&b':') {
        let Some(minute) = two(pos + 1).filter(|_| in_range(pos + 1, b'5')) else {
            return fail;
        };
        wall.minute = minute;
        pos += 3;
        if b.get(pos) == Some(&b':') {
            let Some(second) = two(pos + 1).filter(|_| in_range(pos + 1, b'5')) else {
                return fail;
            };
            wall.second = second;
            pos += 3;
            if b.get(pos) == Some(&b'.') {
                let digits = b[pos + 1..]
                    .iter()
                    .take_while(|c| c.is_ascii_digit())
                    .count();
                if digits == 0 {
                    return fail;
                }
                let kept = &input[pos + 1..pos + 1 + digits.min(6)];
                let precision = u8::try_from(kept.len()).unwrap_or(6);
                wall.micro =
                    kept.parse::<u32>().unwrap_or(0) * 10_u32.pow(6 - u32::from(precision));
                wall.precision = precision;
                pos += 1 + digits;
            }
        }
    }
    let Some(zone) = timex_iso_offset(&input[pos..]) else {
        return fail;
    };
    match zone {
        None => wall.naive().map_or(Parse::Fail, |_| {
            Parse::Ok(Stamp {
                wall,
                zone: StampZone::Utc,
            })
        }),
        Some(name) => {
            // `Timex.NaiveDateTime.new!/7` raises on an invalid date or time.
            if wall.naive().is_none() {
                return Parse::Crash;
            }
            let state = State { wall, zone: None };
            match apply_zone(state, &ZoneToken::Name(name)) {
                Ok(state) => Parse::Ok(Stamp {
                    wall: state.wall,
                    zone: state.zone.map_or(StampZone::Utc, |z| z.stamp_zone()),
                }),
                Err(outcome) => outcome,
            }
        }
    }
}

/// `parse_offset/3` of the ISO parser: `Some(None)` for no offset, the zone
/// name otherwise; the rest of the input is ignored.
#[expect(
    clippy::option_option,
    reason = "a format error differs from no offset"
)]
fn timex_iso_offset(rest: &str) -> Option<Option<String>> {
    let b = rest.as_bytes();
    match b.first() {
        None => return Some(None),
        Some(b'Z') => return Some(Some("Etc/UTC".to_owned())),
        Some(b'+' | b'-') => {}
        Some(_) => return None,
    }
    let sign = char::from(b[0]);
    let in_range = |i: usize, hi: u8| b.get(i).is_some_and(|c| (b'0'..=hi).contains(c));
    let hh = in_range(1, b'1') && in_range(2, b'9');
    if !hh {
        return None;
    }
    let h = &rest[1..3];
    if b.get(3) == Some(&b':') && in_range(4, b'5') && in_range(5, b'9') {
        return Some(Some(format!("{sign}{h}:{}", &rest[4..6])));
    }
    if in_range(3, b'5') && in_range(4, b'9') {
        return Some(Some(format!("{sign}{h}:{}", &rest[3..5])));
    }
    Some(Some(format!("{sign}{h}:00")))
}

// ---------------------------------------------------------------------------
// Cursor
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, Debug)]
struct Cursor<'a> {
    s: &'a str,
    pos: usize,
}

impl<'a> Cursor<'a> {
    const fn new(s: &'a str) -> Self {
        Self { s, pos: 0 }
    }

    fn rest(&self) -> &'a str {
        &self.s[self.pos..]
    }

    fn at_end(&self) -> bool {
        self.pos >= self.s.len()
    }

    fn peek(&self) -> Option<char> {
        self.rest().chars().next()
    }

    fn bump(&mut self) {
        if let Some(c) = self.peek() {
            self.pos += c.len_utf8();
        }
    }

    const fn advance(&mut self, bytes: usize) {
        self.pos += bytes;
    }

    fn eat(&mut self, expected: char) -> bool {
        if self.peek() == Some(expected) {
            self.bump();
            true
        } else {
            false
        }
    }

    fn literal(&mut self, expected: char) -> Option<()> {
        self.eat(expected).then_some(())
    }

    fn sign(&mut self) -> Option<char> {
        let c = self.peek().filter(|c| matches!(c, '+' | '-'))?;
        self.bump();
        Some(c)
    }

    fn take_while(&mut self, pred: impl Fn(char) -> bool) -> &'a str {
        let start = self.pos;
        while let Some(c) = self.peek().filter(|c| pred(*c)) {
            self.pos += c.len_utf8();
        }
        &self.s[start..self.pos]
    }

    /// Between `min` and `max` ASCII digits, as many as there are.
    fn digits_str(&mut self, min: usize, max: usize) -> Option<&'a str> {
        let count = self
            .rest()
            .bytes()
            .take(max)
            .take_while(u8::is_ascii_digit)
            .count();
        if count < min {
            return None;
        }
        let digits = &self.s[self.pos..self.pos + count];
        self.pos += count;
        Some(digits)
    }

    fn digits(&mut self, min: usize, max: usize) -> Option<u32> {
        let start = *self;
        let value = self.digits_str(min, max).and_then(|d| d.parse().ok());
        if value.is_none() {
            *self = start;
        }
        value
    }

    /// `choice(fixed_integer(max) .. fixed_integer(min))`: the first width
    /// whose next characters are all digits.
    fn fixed_digits(&mut self, max: usize, min: usize) -> Option<&'a str> {
        let available = self.rest().bytes().take_while(u8::is_ascii_digit).count();
        let n = (min..=max).rev().find(|n| *n <= available)?;
        let digits = &self.s[self.pos..self.pos + n];
        self.pos += n;
        Some(digits)
    }

    fn unsigned(&mut self) -> Option<i64> {
        let digits = self.take_while(|c| c.is_ascii_digit());
        if digits.is_empty() {
            return None;
        }
        digits.parse().ok()
    }
}

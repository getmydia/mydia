//! Cron entries and Oban's 5-field expressions (`Oban.Cron.Expression`).
//!
//! Expressions are evaluated in UTC, once per minute, with no catch-up for
//! minutes the server was down (as Oban). Fields: minute 0-59, hour 0-23,
//! day 1-31, month 1-12 (or `JAN`..`DEC`), weekday 0-6 with Sunday 0 (or
//! `SUN`..`SAT`); each a comma list of `*`, `n`, `a-b`, `*/s`, `a-b/s` or
//! `a/s`. All five must match (no Vixie day-of-month/weekday OR). Nicknames:
//! `@yearly`, `@annually`, `@monthly`, `@weekly`, `@daily`, `@midnight`,
//! `@hourly`. `@reboot` is not supported (mydia does not use it).

use chrono::{DateTime, Datelike, Timelike, Utc};
use serde_json::{Map, Value};

use crate::{JobsError, WorkerDef};

/// One crontab line: an expression, the worker it enqueues and its args.
///
/// ```
/// use mydia_jobs::{CronEntry, WorkerDef};
///
/// const MOVIE_SEARCH: WorkerDef = WorkerDef::new("Mydia.Jobs.MovieSearch").queue("search");
/// let entry = CronEntry::new("0 * * * *", MOVIE_SEARCH)
///     .args(serde_json::json!({"mode": "all_monitored"}));
/// ```
#[derive(Debug, Clone, PartialEq)]
pub struct CronEntry {
    pub expr: String,
    pub worker: WorkerDef,
    pub args: Value,
}

impl CronEntry {
    /// An entry with empty args. The expression is checked when the engine
    /// is built (an invalid one aborts boot, as Oban refuses to start).
    pub fn new(expr: impl Into<String>, worker: WorkerDef) -> Self {
        CronEntry {
            expr: expr.into(),
            worker,
            args: Value::Object(Map::new()),
        }
    }

    /// `args:` for every job this entry inserts.
    #[must_use]
    pub fn args(mut self, args: Value) -> Self {
        self.args = args;
        self
    }
}

/// Every cron entry the features registered, kept in `Services` so the
/// admin jobs page can list schedules (Elixir's `Oban.config().plugins`
/// crontab, read by `Mydia.Jobs.list_cron_jobs/0`).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Crontab(Vec<CronEntry>);

impl Crontab {
    pub fn new(entries: impl IntoIterator<Item = CronEntry>) -> Self {
        Crontab(entries.into_iter().collect())
    }

    /// The entries, in registration order.
    pub fn entries(&self) -> &[CronEntry] {
        &self.0
    }

    /// The entry enqueuing `worker` (a worker name such as
    /// `Mydia.Jobs.LibraryScanner`), for a manual trigger.
    pub fn find(&self, worker: &str) -> Option<&CronEntry> {
        self.0.iter().find(|entry| entry.worker.name == worker)
    }
}

/// A parsed expression.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CronExpr {
    minutes: u64,
    hours: u64,
    days: u64,
    months: u64,
    weekdays: u64,
}

const DOW: [(&str, &str); 7] = [
    ("SUN", "0"),
    ("MON", "1"),
    ("TUE", "2"),
    ("WED", "3"),
    ("THU", "4"),
    ("FRI", "5"),
    ("SAT", "6"),
];

const MON: [(&str, &str); 12] = [
    ("JAN", "1"),
    ("FEB", "2"),
    ("MAR", "3"),
    ("APR", "4"),
    ("MAY", "5"),
    ("JUN", "6"),
    ("JUL", "7"),
    ("AUG", "8"),
    ("SEP", "9"),
    ("OCT", "10"),
    ("NOV", "11"),
    ("DEC", "12"),
];

/// Days per month for the "can this day ever occur" check (February 29).
const MAX_DAYS: [u32; 12] = [31, 29, 31, 30, 31, 30, 31, 31, 30, 31, 30, 31];

impl CronExpr {
    /// Parses `input` like `Oban.Cron.Expression.parse/1`.
    pub fn parse(input: &str) -> Result<CronExpr, JobsError> {
        let nickname = match input {
            "@annually" | "@yearly" => Some("0 0 1 1 *"),
            "@monthly" => Some("0 0 1 * *"),
            "@weekly" => Some("0 0 * * 0"),
            "@midnight" | "@daily" => Some("0 0 * * *"),
            "@hourly" => Some("0 * * * *"),
            _ => None,
        };
        let err = |message: String| JobsError::Cron {
            expr: input.to_owned(),
            message,
        };
        let text = nickname.unwrap_or(input);
        let parts: Vec<&str> = text.split_whitespace().collect();
        let [mi, hr, da, mo, wd] = parts.as_slice() else {
            return Err(err(format!(
                "incorrect number of fields in expression: {input}"
            )));
        };
        let days = parse_field(da, 1, 31).map_err(err)?;
        let months = parse_field(&translate(mo, &MON), 1, 12).map_err(err)?;
        if *da != "*" && *mo != "*" {
            let aligned = (1..=12u32).any(|m| {
                months & (1 << m) != 0
                    && (1..=MAX_DAYS[m as usize - 1]).any(|d| days & (1 << d) != 0)
            });
            if !aligned {
                return Err(err(format!("no day in {da:?} can occur in months {mo:?}")));
            }
        }
        Ok(CronExpr {
            minutes: parse_field(mi, 0, 59).map_err(err)?,
            hours: parse_field(hr, 0, 23).map_err(err)?,
            days,
            months,
            weekdays: parse_field(&translate(wd, &DOW), 0, 6).map_err(err)?,
        })
    }

    /// The first minute after `at` (UTC) the expression fires in, looking
    /// at most five years ahead (`Crontab.Scheduler.get_next_run_date/2`).
    pub fn next_after(&self, at: DateTime<Utc>) -> Option<DateTime<Utc>> {
        let start = at.with_second(0)?.with_nanosecond(0)? + chrono::Duration::minutes(1);
        let mut candidate = start;
        let limit = start + chrono::Duration::days(366 * 5);
        while candidate < limit {
            if !bit(self.months, candidate.month()) {
                // Skip to the first minute of the next month.
                let (year, month) = if candidate.month() == 12 {
                    (candidate.year() + 1, 1)
                } else {
                    (candidate.year(), candidate.month() + 1)
                };
                candidate = candidate
                    .with_day(1)?
                    .with_month(month)?
                    .with_year(year)?
                    .with_hour(0)?
                    .with_minute(0)?;
                continue;
            }
            if self.matches(candidate) {
                return Some(candidate);
            }
            candidate += chrono::Duration::minutes(1);
        }
        None
    }

    /// Whether the expression fires in the minute containing `at` (UTC).
    pub fn matches(&self, at: DateTime<Utc>) -> bool {
        let dow = at.weekday().num_days_from_sunday();
        bit(self.months, at.month())
            && bit(self.weekdays, dow)
            && bit(self.days, at.day())
            && bit(self.hours, at.hour())
            && bit(self.minutes, at.minute())
    }
}

fn bit(set: u64, n: u32) -> bool {
    set & (1u64 << n) != 0
}

fn translate(field: &str, names: &[(&str, &str)]) -> String {
    names
        .iter()
        .fold(field.to_owned(), |acc, (name, n)| acc.replace(name, n))
}

fn parse_field(field: &str, min: u32, max: u32) -> Result<u64, String> {
    let mut set = 0u64;
    for part in field.split(',').map(str::trim) {
        for n in parse_part(part, min, max)? {
            if n < min || n > max {
                return Err(format!(
                    "expression field {field} is out of range: {min}..{max}"
                ));
            }
            set |= 1 << n;
        }
    }
    Ok(set)
}

fn number(text: &str) -> Result<u32, String> {
    if text.is_empty() || !text.bytes().all(|b| b.is_ascii_digit()) {
        return Err(format!("unrecognized cron expression: {text}"));
    }
    text.parse()
        .map_err(|_| format!("unrecognized cron expression: {text}"))
}

/// Oban accepts steps of 1..99 written without a leading zero.
fn step(text: &str, part: &str) -> Result<usize, String> {
    let ok = matches!(text.len(), 1 | 2) && !text.starts_with('0');
    let n = if ok { number(text).ok() } else { None };
    n.and_then(|n| usize::try_from(n).ok())
        .ok_or_else(|| format!("unrecognized cron expression: {part}"))
}

fn parse_part(part: &str, min: u32, max: u32) -> Result<Vec<u32>, String> {
    if part == "*" {
        return Ok((min..=max).collect());
    }
    if let Some(s) = part.strip_prefix("*/") {
        let s = step(s, part)?;
        return Ok((min..=max).step_by(s).collect());
    }
    if let Some((range, s)) = part.split_once('/') {
        let s = step(s, part)?;
        return Ok(parse_range(range, min, max)?
            .into_iter()
            .step_by(s)
            .collect());
    }
    if part.contains('-') {
        return parse_range(part, min, max);
    }
    number(part).map(|n| vec![n])
}

/// `a-b`, or `a` meaning `a-max` (only reachable from `a/s`).
fn parse_range(part: &str, min: u32, max: u32) -> Result<Vec<u32>, String> {
    let (lo, hi) = match part.split_once('-') {
        Some((lo, hi)) => (number(lo)?, number(hi)?),
        None => (number(part)?, max),
    };
    if lo > hi {
        return Err(format!(
            "min ({lo}) of range must be less than or equal to the max ({hi})"
        ));
    }
    if lo < min || hi > max {
        return Err(format!(
            "expression field {part} is out of range: {min}..{max}"
        ));
    }
    Ok((lo..=hi).collect())
}

/// The value Oban stores as `meta.cron_name`: a stable name for the entry.
/// Oban hashes the Elixir term with `:erlang.phash2/1`, which cannot be
/// reproduced here; this is a stable decimal hash of the same inputs.
pub(crate) fn entry_name(entry: &CronEntry) -> String {
    use sha2::{Digest, Sha256};
    let digest = Sha256::digest(
        format!(
            "{}\u{0}{}\u{0}{}",
            entry.expr, entry.worker.name, entry.args
        )
        .as_bytes(),
    );
    let mut bytes = [0u8; 4];
    bytes.copy_from_slice(&digest[..4]);
    // phash2 values are below 2^27; keep the same magnitude.
    (u32::from_be_bytes(bytes) % (1 << 27)).to_string()
}

#[cfg(test)]
mod tests {
    use chrono::TimeZone as _;

    use super::*;

    fn at(y: i32, mo: u32, d: u32, h: u32, mi: u32) -> DateTime<Utc> {
        Utc.with_ymd_and_hms(y, mo, d, h, mi, 0)
            .single()
            .unwrap_or_default()
    }

    #[test]
    fn parses_every_elixir_crontab_expression() {
        // config/config.exs:313-366 at 870a9ecb0.
        for expr in [
            "* * * * *",
            "*/2 * * * *",
            "0 * * * *",
            "*/30 * * * *",
            "0 2 * * 0",
            "0 3 * * *",
            "45 * * * *",
            "*/15 * * * *",
            "*/5 * * * *",
            "0 5 * * 0",
            "30 0 * * *",
            "30 6,12,18 * * *",
            "15 5 * * *",
            "0 5 * * *",
            "30 5 * * *",
            "0 4 * * *",
            "30 4 * * *",
            "45 4 * * *",
            "0 7 * * *",
            "0 6 * * 1",
            "0 1 * * *",
            "5 0 * * *",
        ] {
            assert!(CronExpr::parse(expr).is_ok(), "{expr}");
        }
    }

    #[test]
    fn next_after_finds_the_following_minute() {
        let every_six_hours = CronExpr::parse("0 */6 * * *").unwrap();
        assert_eq!(
            every_six_hours.next_after(at(2026, 12, 16, 7, 30)),
            Some(at(2026, 12, 16, 12, 0))
        );
        // Strictly after: a matching minute is not its own next run.
        assert_eq!(
            every_six_hours.next_after(at(2026, 12, 16, 12, 0)),
            Some(at(2026, 12, 16, 18, 0))
        );
        let sundays = CronExpr::parse("0 2 * * 0").unwrap();
        assert_eq!(
            sundays.next_after(at(2026, 12, 16, 0, 0)),
            Some(at(2026, 12, 20, 2, 0))
        );
        let yearly = CronExpr::parse("0 0 1 1 *").unwrap();
        assert_eq!(
            yearly.next_after(at(2026, 12, 16, 0, 0)),
            Some(at(2027, 1, 1, 0, 0))
        );
    }

    #[test]
    fn matches_like_oban() {
        let every_two = CronExpr::parse("*/2 * * * *").unwrap_or_else(|e| unreachable!("{e}"));
        assert!(every_two.matches(at(2026, 12, 16, 10, 4)));
        assert!(!every_two.matches(at(2026, 12, 16, 10, 5)));

        let list = CronExpr::parse("30 6,12,18 * * *").unwrap_or_else(|e| unreachable!("{e}"));
        assert!(list.matches(at(2026, 12, 16, 12, 30)));
        assert!(!list.matches(at(2026, 12, 16, 13, 30)));

        // 2026-12-20 is a Sunday.
        let sunday = CronExpr::parse("0 2 * * 0").unwrap_or_else(|e| unreachable!("{e}"));
        assert!(sunday.matches(at(2026, 12, 20, 2, 0)));
        assert!(!sunday.matches(at(2026, 12, 21, 2, 0)));
        let named = CronExpr::parse("0 2 * DEC SUN").unwrap_or_else(|e| unreachable!("{e}"));
        assert!(named.matches(at(2026, 12, 20, 2, 0)));

        // Both day and weekday must match (no Vixie OR).
        let both = CronExpr::parse("0 0 1 * 1").unwrap_or_else(|e| unreachable!("{e}"));
        assert!(!both.matches(at(2026, 12, 1, 0, 0))); // a Tuesday
        assert!(both.matches(at(2027, 2, 1, 0, 0))); // a Monday

        let range_step =
            CronExpr::parse("10-30/10 * * * *").unwrap_or_else(|e| unreachable!("{e}"));
        assert!(range_step.matches(at(2026, 1, 1, 0, 20)));
        assert!(!range_step.matches(at(2026, 1, 1, 0, 40)));

        let hourly = CronExpr::parse("@hourly").unwrap_or_else(|e| unreachable!("{e}"));
        assert!(hourly.matches(at(2026, 1, 1, 7, 0)));
    }

    #[test]
    fn rejects_what_oban_rejects() {
        for bad in [
            "* * * *",
            "60 * * * *",
            "* 24 * * *",
            "*/0 * * * *",
            "*/100 * * * *",
            "5-1 * * * *",
            "0 0 30 2 *",
            "* * * * 7",
            "x * * * *",
            "@reboot",
        ] {
            assert!(CronExpr::parse(bad).is_err(), "{bad}");
        }
    }
}

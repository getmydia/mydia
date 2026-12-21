//! Cardigann date filters (`dateparse`/`timeparse`, `timeago`/`reltime`,
//! `fuzzytime`): Elixir's `cardigann_filter_impl_test.exs` cases, plus every
//! case of `fixtures/filters/dates.jsonl`, whose expected values Elixir's
//! `Mydia.Indexers.CardigannFilters.apply/2` produced.
//!
//! The fixture writes a now-relative result as `@ago:<seconds>` (now minus
//! that many seconds, microsecond precision) or `@day:<days>:<time>` (today
//! plus that many days, then the time and zone as written), and a value
//! Elixir raised on as `@crash:<message>` (the filter leaves it unchanged).
//! It was produced on 2026-12-21, the date of `NOW`, which `%r` reads.

use chrono::{DateTime, Duration, TimeZone as _, Utc};
use mydia_indexers::cardigann::filters::{apply, apply_at};

fn now() -> DateTime<Utc> {
    Utc.with_ymd_and_hms(2026, 12, 21, 12, 34, 56)
        .single()
        .map(|dt| dt + Duration::microseconds(789_012))
        .unwrap_or_default()
}

fn filter(name: &str, args: &[&str], value: &str) -> String {
    let args: Vec<String> = args.iter().map(|a| (*a).to_owned()).collect();
    apply_at(name, &args, value, now())
}

fn micros(dt: DateTime<Utc>) -> String {
    dt.format("%Y-%m-%dT%H:%M:%S%.6fZ").to_string()
}

fn expected_for(expected: &str, value: &str) -> String {
    if let Some(seconds) = expected.strip_prefix("@ago:") {
        let seconds: i64 = seconds.parse().unwrap_or_default();
        return micros(now() - Duration::seconds(seconds));
    }
    if let Some(rest) = expected.strip_prefix("@day:") {
        let (days, time) = rest.split_once(':').unwrap_or_default();
        let days: i64 = days.parse().unwrap_or_default();
        let date = now().date_naive() + Duration::days(days);
        return format!("{}{time}", date.format("%Y-%m-%d"));
    }
    if expected.starts_with("@crash:") {
        return value.to_owned();
    }
    expected.to_owned()
}

#[test]
fn date_filters_match_elixir_on_every_fixture_case() {
    let fixture = include_str!("fixtures/filters/dates.jsonl");
    let mut mismatches = Vec::new();
    let mut count = 0;
    for line in fixture.lines().filter(|l| !l.trim().is_empty()) {
        let case: serde_json::Value = serde_json::from_str(line).unwrap_or_default();
        let name = case["filter"].as_str().unwrap_or_default();
        let value = case["value"].as_str().unwrap_or_default();
        let args: Vec<String> = case["args"]
            .as_array()
            .map(|a| {
                a.iter()
                    .filter_map(|v| v.as_str().map(str::to_owned))
                    .collect()
            })
            .unwrap_or_default();
        let expected = expected_for(case["expected"].as_str().unwrap_or_default(), value);
        let got = apply_at(name, &args, value, now());
        count += 1;
        if got != expected {
            mismatches.push(format!(
                "{name} {args:?} {value:?}: expected {expected:?}, got {got:?}"
            ));
        }
    }
    assert!(count > 400, "fixture has {count} cases");
    assert!(
        mismatches.is_empty(),
        "{} mismatches:\n{}",
        mismatches.len(),
        mismatches.join("\n")
    );
}

// --- dateparse/timeparse filter -------------------------------------------

#[test]
fn dateparse_parses_go_layouts() {
    assert_eq!(
        filter("dateparse", &["2006-01-02"], "2024-01-15"),
        "2024-01-15T00:00:00Z"
    );
    assert_eq!(
        filter("dateparse", &["2006-01-02 15:04:05"], "2024-01-15 14:30:00"),
        "2024-01-15T14:30:00Z"
    );
    assert_eq!(
        filter("dateparse", &["02 Jan 2006"], "15 Jan 2024"),
        "2024-01-15T00:00:00Z"
    );
    assert_eq!(
        filter("dateparse", &["January 02, 2006"], "January 15, 2024"),
        "2024-01-15T00:00:00Z"
    );
    assert_eq!(
        filter("dateparse", &["01/02/2006 03:04 PM"], "01/15/2024 02:30 PM"),
        "2024-01-15T14:30:00Z"
    );
    assert_eq!(
        filter(
            "dateparse",
            &["2006-01-02T15:04:05Z07:00"],
            "2024-03-15T10:30:00Z"
        ),
        "2024-03-15T10:30:00Z"
    );
    assert_eq!(
        filter(
            "dateparse",
            &["Mon, 02 Jan 2006 15:04:05 MST"],
            "Mon, 15 Jul 2024 10:30:00 CET"
        ),
        "2024-07-15T10:30:00+02:00"
    );
}

#[test]
fn dateparse_parses_dotnet_layouts() {
    assert_eq!(
        filter(
            "dateparse",
            &["ddd, dd MMM yyyy HH:mm:ss zzz"],
            "Sat, 03 Jan 2031 01:27:58 +00:00"
        ),
        "2031-01-03T01:27:58Z"
    );
    assert_eq!(
        filter("dateparse", &["d MMM yy zzz"], "12 Oct 26 +03:00"),
        "2026-10-12T00:00:00+03:00"
    );
    assert_eq!(
        filter("dateparse", &["d MMM yy zzz"], "12\u{a0}Oct\u{a0}26 +03:00"),
        "2026-10-12T00:00:00+03:00"
    );
    assert_eq!(
        filter("dateparse", &["yyyy-MM-ddHH:mm:ss"], "2031-02-0304:05:06"),
        "2031-02-03T04:05:06Z"
    );
}

#[test]
fn dateparse_falls_back_to_iso8601_and_keeps_unparsed_values() {
    assert_eq!(
        filter("timeparse", &["2006-01-02"], "2024-01-15"),
        "2024-01-15T00:00:00Z"
    );
    assert_eq!(
        filter("dateparse", &["2006-01-02"], "not-a-date"),
        "not-a-date"
    );
    assert_eq!(
        filter("dateparse", &["htt MMM. d"], "2024-01-15T10:30:00+02:00"),
        "2024-01-15T08:30:00Z"
    );
    // Elixir's clause takes exactly one layout.
    assert_eq!(
        filter("dateparse", &[], "2024-01-15T10:30:00Z"),
        "2024-01-15T10:30:00Z"
    );
    assert_eq!(filter("dateparse", &[], "2024-01-15"), "2024-01-15");
}

// --- timeago/reltime filter -----------------------------------------------

#[test]
fn timeago_subtracts_each_amount_from_now() {
    for (value, seconds) in [
        ("2 hours ago", 7200),
        ("30 minutes ago", 1800),
        ("1 day 2 hours ago", 93_600),
        ("now", 0),
        ("5m ago", 300),
        ("1 day, 2 hours and 30 minutes ago", 95_400),
    ] {
        assert_eq!(
            filter("timeago", &[], value),
            micros(now() - Duration::seconds(seconds)),
            "{value}"
        );
    }
    assert_eq!(
        filter("reltime", &[], "3 days ago"),
        micros(now() - Duration::seconds(259_200))
    );
}

#[test]
fn timeago_reads_the_current_time_without_an_injected_clock() {
    let before = Utc::now();
    let result = apply("timeago", &[], "1 hour ago");
    let parsed = DateTime::parse_from_rfc3339(&result).map(|dt| dt.with_timezone(&Utc));
    let diff = parsed
        .map(|dt| (before - dt).num_seconds())
        .unwrap_or_default();
    assert!((3595..=3600).contains(&diff), "{result}");
}

// --- fuzzytime filter -----------------------------------------------------

#[test]
fn fuzzytime_parses_unix_times_relative_days_and_dates() {
    assert_eq!(
        filter("fuzzytime", &[], "1705276800"),
        "2024-01-15T00:00:00Z"
    );
    assert_eq!(
        filter("fuzzytime", &[], "1705276800000"),
        "2024-01-15T00:00:00Z"
    );
    assert_eq!(filter("fuzzytime", &[], "now"), micros(now()));
    assert_eq!(
        filter("fuzzytime", &[], "2 hours ago"),
        micros(now() - Duration::hours(2))
    );
    assert_eq!(
        filter("fuzzytime", &[], "Today 14:30"),
        "2026-12-21T14:30:00Z"
    );
    assert_eq!(
        filter("fuzzytime", &[], "Yesterday 10:00"),
        "2026-12-20T10:00:00Z"
    );
    assert_eq!(
        filter("fuzzytime", &[], "Mon, 15 Jan 2024 10:30:00 GMT"),
        "2024-01-15T10:30:00Z"
    );
    assert_eq!(
        filter("fuzzytime", &[], "2024-01-15T10:30:00+01:00"),
        "2024-01-15T10:30:00+01:00"
    );
    assert_eq!(
        filter("fuzzytime", &[], "15-Jan-2024 10:30:00"),
        "2024-01-15T10:30:00Z"
    );
    assert_eq!(
        filter("fuzzytime", &[], "not parseable at all xyz"),
        "not parseable at all xyz"
    );
}

#[test]
fn values_elixir_raises_on_are_left_unchanged() {
    assert_eq!(filter("fuzzytime", &[], "Today 25:00"), "Today 25:00");
    assert_eq!(filter("timeago", &[], ".5 hours ago"), ".5 hours ago");
    assert_eq!(
        filter(
            "dateparse",
            &["2006-01-02 15:04:05 MST"],
            "2024-10-27 02:30:00 Europe/Paris"
        ),
        "2024-10-27 02:30:00 Europe/Paris"
    );
}

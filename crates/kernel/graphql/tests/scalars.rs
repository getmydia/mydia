//! `DateTime` and `Date` as Absinthe writes and reads them.
#![allow(
    clippy::unwrap_used,
    reason = "test: a setup failure or an unexpected result must fail the test"
)]

use async_graphql::{InputType as _, OutputType, Value};
use chrono::{DateTime, NaiveDate, Utc};
use mydia_graphql::{GqlDate, GqlDateTime};

#[test]
fn datetime_digits_follow_the_column_type() {
    let at: DateTime<Utc> = "2026-01-02T03:04:05.123456789Z".parse().unwrap();
    assert_eq!(
        GqlDateTime::secs(at).to_value(),
        Value::String("2026-01-02T03:04:05Z".to_owned())
    );
    assert_eq!(
        GqlDateTime::usec(at).to_value(),
        Value::String("2026-01-02T03:04:05.123456Z".to_owned())
    );
    let whole: DateTime<Utc> = "2026-01-02T03:04:05Z".parse().unwrap();
    assert_eq!(
        GqlDateTime::usec(whole).to_value(),
        Value::String("2026-01-02T03:04:05.000000Z".to_owned())
    );

    // Input with an offset is converted to UTC.
    let parsed =
        GqlDateTime::parse(Some(Value::String("2026-01-02T05:04:05+02:00".to_owned()))).unwrap();
    assert_eq!(parsed.value(), whole);
    assert!(GqlDateTime::parse(Some(Value::String("2026-01-02".to_owned()))).is_err());
    assert_eq!(<GqlDateTime as OutputType>::type_name(), "DateTime");
}

#[test]
fn date_is_iso_without_time() {
    let date = GqlDate(NaiveDate::from_ymd_opt(2026, 3, 4).unwrap());
    assert_eq!(date.to_value(), Value::String("2026-03-04".to_owned()));
    assert_eq!(
        GqlDate::parse(Some(Value::String("2026-03-04".to_owned()))).unwrap(),
        date
    );
    assert!(GqlDate::parse(Some(Value::String("2026-03-04T00:00:00Z".to_owned()))).is_err());
    assert_eq!(<GqlDate as OutputType>::type_name(), "Date");
}

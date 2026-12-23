//! The schema's only custom scalars, `DateTime` and `Date`, written as
//! Absinthe's built-ins write them.

use async_graphql::{InputValueError, InputValueResult, Scalar, ScalarType, Value};
use chrono::{DateTime, NaiveDate, SecondsFormat, Utc};

/// GraphQL `DateTime`: ISO 8601 in UTC with `Z`. The fraction digits are
/// those of the Elixir column type: none for `utc_datetime` ([`Self::secs`]),
/// six for `utc_datetime_usec` ([`Self::usec`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct GqlDateTime {
    value: DateTime<Utc>,
    usec: bool,
}

impl GqlDateTime {
    /// A `utc_datetime` value: `2026-01-02T03:04:05Z` (any fraction dropped).
    pub fn secs(value: DateTime<Utc>) -> Self {
        Self { value, usec: false }
    }

    /// A `utc_datetime_usec` value: `2026-01-02T03:04:05.123456Z`.
    pub fn usec(value: DateTime<Utc>) -> Self {
        Self { value, usec: true }
    }

    pub fn value(&self) -> DateTime<Utc> {
        self.value
    }
}

// The doc comment is the scalar's description, Absinthe's text verbatim.
#[expect(clippy::doc_markdown, reason = "Absinthe's description text")]
/// The `DateTime` scalar type represents a date and time in the UTC
/// timezone. The DateTime appears in a JSON response as an ISO8601
/// formatted string, including UTC timezone ("Z"). The parsed date and time
/// string will be converted to UTC if there is an offset.
#[Scalar(name = "DateTime")]
impl ScalarType for GqlDateTime {
    fn parse(value: Value) -> InputValueResult<Self> {
        let Value::String(s) = &value else {
            return Err(InputValueError::expected_type(value));
        };
        let parsed = DateTime::parse_from_rfc3339(s)
            .map_err(|_| InputValueError::expected_type(value.clone()))?
            .with_timezone(&Utc);
        Ok(if parsed.timestamp_subsec_nanos() == 0 {
            Self::secs(parsed)
        } else {
            Self::usec(parsed)
        })
    }

    fn to_value(&self) -> Value {
        let format = if self.usec {
            SecondsFormat::Micros
        } else {
            SecondsFormat::Secs
        };
        Value::String(self.value.to_rfc3339_opts(format, true))
    }
}

/// GraphQL `Date`: `YYYY-MM-DD`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct GqlDate(pub NaiveDate);

/// The `Date` scalar type represents a date. The Date appears in a JSON
/// response as an ISO8601 formatted string, without a time component.
#[Scalar(name = "Date")]
impl ScalarType for GqlDate {
    fn parse(value: Value) -> InputValueResult<Self> {
        let Value::String(s) = &value else {
            return Err(InputValueError::expected_type(value));
        };
        NaiveDate::parse_from_str(s, "%Y-%m-%d")
            .map(Self)
            .map_err(|_| InputValueError::expected_type(value.clone()))
    }

    fn to_value(&self) -> Value {
        Value::String(self.0.format("%Y-%m-%d").to_string())
    }
}

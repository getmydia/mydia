//! Column codecs matching the encodings Elixir's mydia writes.
//!
//! | Type           | Ecto type           | SQLite (TEXT)                 | Postgres       |
//! |----------------|---------------------|-------------------------------|----------------|
//! | [`DbUuid`]       | `binary_id`         | `b0f2d6e3-12c0-...` lowercase | `uuid`         |
//! | [`UtcSeconds`]   | `utc_datetime`      | `2026-08-18T21:01:36Z`        | `timestamp(0)` |
//! | [`UtcMicros`]    | `utc_datetime_usec` | `2026-08-18T21:01:36.123456Z` | `timestamp`    |
//! | [`NaiveSeconds`] | `naive_datetime`    | `2026-08-18T21:01:36`         | `timestamp(0)` |
//! | [`JsonMap`]      | `map`               | compact JSON text             | `jsonb`        |
//!
//! Booleans need no codec: SeaORM's `bool` is INTEGER 0/1 on SQLite already.
//! Postgres timestamps are `without time zone` and hold UTC.
//!
//! # Binding mechanism
//!
//! SeaORM's own `Uuid` binds as a BLOB on SQLite and its chrono types bind as
//! `+00:00`-suffixed text, so neither can be used. One entity definition must
//! bind TEXT on SQLite and the native type on Postgres, but a value is turned
//! into a [`Value`] before the backend is known.
//!
//! Chosen: every codec converts to `Value::Enum { type_name, value }`, the
//! variant `SeaQuery` uses for Postgres enum values, with `value` the Elixir text
//! encoding and `type_name` the Postgres type (`uuid`, `timestamp`, `jsonb`).
//! `SeaQuery` renders that per backend at statement-build time:
//!
//! - Postgres: `$1::"uuid"`, binding the text; Postgres parses it into the
//!   column's native type. This covers inserts, updates, and every filter
//!   operand (`eq`, `gt`, `is_in`, ...), because each goes through
//!   `prepare_value`.
//! - SQLite: a plain `?` bound as TEXT, no cast. The text is stored as-is.
//!
//! Reading checks the row's backend ([`QueryResult::try_as_pg_row`]): native
//! decode on Postgres, parse the text on SQLite.
//!
//! Rejected:
//!
//! - Plain `Value::String` everywhere: sqlx sends the parameter typed `text`,
//!   and Postgres refuses it for a `uuid`/`timestamp`/`jsonb` column ("column
//!   is of type uuid but expression is of type text"); there is no implicit
//!   text-to-uuid assignment cast.
//! - `#[sea_orm(save_as = "uuid", select_as = "text")]`: the derive emits
//!   `CAST(.. AS uuid)` on every backend. On SQLite an unknown type name gets
//!   NUMERIC affinity, which mangles UUIDs whose prefix parses as a number.
//!   It would also have to be repeated on every generated column.
//! - Native `Value::Uuid`/`Value::ChronoDateTime*`: wrong encoding on SQLite
//!   (BLOB, `+00:00`), as noted above.
//! - A hand-written `ColumnTrait::save_as` that casts only on Postgres: works,
//!   but every generated entity would need a manual `ColumnTrait` impl instead
//!   of `DeriveEntityModel`.
//!
//! Caveat: these values report `Value::Enum` to code that inspects [`Value`]s.
//! Inside SeaORM only `ActiveEnum` handling looks at that variant, and it
//! passes such values through unchanged.

use std::borrow::Cow;

use chrono::{DateTime, NaiveDateTime, SecondsFormat, Utc};
use sea_orm::sea_query::{
    ArrayType, ColumnType, Enum, EnumTypeName, Nullable, OptionEnum, ValueType, ValueTypeErr,
};
use sea_orm::{
    ColIdx, DbErr, IntoActiveValue, QueryResult, TryFromU64, TryGetError, TryGetable, Value,
};

/// A UUID primary or foreign key (Ecto `binary_id`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct DbUuid(pub uuid::Uuid);

/// Ecto `utc_datetime`: whole seconds; sub-second input is truncated on write.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct UtcSeconds(pub DateTime<Utc>);

/// Ecto `utc_datetime_usec`: microsecond precision.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct UtcMicros(pub DateTime<Utc>);

/// Ecto `naive_datetime`: whole seconds, no zone.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct NaiveSeconds(pub NaiveDateTime);

/// Ecto `map`: any JSON value.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct JsonMap(pub serde_json::Value);

/// The per-type parts of a codec; [`impl_codec!`] builds the SeaORM traits.
trait TextCodec: Sized {
    /// Postgres type the bound text is cast to.
    const PG_TYPE: &'static str;
    /// SeaORM column type (schema generation only; binding ignores it).
    fn column_type() -> ColumnType;
    /// The Elixir text encoding.
    fn encode(&self) -> String;
    /// Parses the SQLite text encoding.
    fn decode(text: &str) -> Option<Self>;
    /// Decodes the native Postgres column.
    fn get_pg<I: ColIdx>(res: &QueryResult, idx: I) -> Result<Self, TryGetError>;
}

/// `2026-08-18T21:01:36`, optional fraction, optional `Z` or offset; also
/// accepts a space separator. Offsets are converted to UTC.
fn parse_utc(text: &str) -> Option<DateTime<Utc>> {
    if let Ok(dt) = DateTime::parse_from_rfc3339(text) {
        return Some(dt.with_timezone(&Utc));
    }
    parse_naive(text.strip_suffix('Z').unwrap_or(text)).map(|n| n.and_utc())
}

fn parse_naive(text: &str) -> Option<NaiveDateTime> {
    ["%Y-%m-%dT%H:%M:%S%.f", "%Y-%m-%d %H:%M:%S%.f"]
        .into_iter()
        .find_map(|fmt| NaiveDateTime::parse_from_str(text, fmt).ok())
}

fn pg_timestamp<I: ColIdx>(res: &QueryResult, idx: I) -> Result<NaiveDateTime, TryGetError> {
    <NaiveDateTime as TryGetable>::try_get_by(res, idx)
}

impl TextCodec for DbUuid {
    const PG_TYPE: &'static str = "uuid";
    fn column_type() -> ColumnType {
        ColumnType::Uuid
    }
    fn encode(&self) -> String {
        self.0.hyphenated().to_string()
    }
    fn decode(text: &str) -> Option<Self> {
        uuid::Uuid::parse_str(text).ok().map(DbUuid)
    }
    fn get_pg<I: ColIdx>(res: &QueryResult, idx: I) -> Result<Self, TryGetError> {
        <uuid::Uuid as TryGetable>::try_get_by(res, idx).map(DbUuid)
    }
}

impl TextCodec for UtcSeconds {
    const PG_TYPE: &'static str = "timestamp";
    fn column_type() -> ColumnType {
        ColumnType::DateTime
    }
    fn encode(&self) -> String {
        // `Secs` drops the fraction: truncation, where `timestamp(0)` would round.
        self.0.to_rfc3339_opts(SecondsFormat::Secs, true)
    }
    fn decode(text: &str) -> Option<Self> {
        parse_utc(text).map(UtcSeconds)
    }
    fn get_pg<I: ColIdx>(res: &QueryResult, idx: I) -> Result<Self, TryGetError> {
        pg_timestamp(res, idx).map(|n| UtcSeconds(n.and_utc()))
    }
}

impl TextCodec for UtcMicros {
    const PG_TYPE: &'static str = "timestamp";
    fn column_type() -> ColumnType {
        ColumnType::DateTime
    }
    fn encode(&self) -> String {
        self.0.to_rfc3339_opts(SecondsFormat::Micros, true)
    }
    fn decode(text: &str) -> Option<Self> {
        parse_utc(text).map(UtcMicros)
    }
    fn get_pg<I: ColIdx>(res: &QueryResult, idx: I) -> Result<Self, TryGetError> {
        pg_timestamp(res, idx).map(|n| UtcMicros(n.and_utc()))
    }
}

impl TextCodec for NaiveSeconds {
    const PG_TYPE: &'static str = "timestamp";
    fn column_type() -> ColumnType {
        ColumnType::DateTime
    }
    fn encode(&self) -> String {
        self.0.format("%Y-%m-%dT%H:%M:%S").to_string()
    }
    fn decode(text: &str) -> Option<Self> {
        parse_naive(text).map(NaiveSeconds)
    }
    fn get_pg<I: ColIdx>(res: &QueryResult, idx: I) -> Result<Self, TryGetError> {
        pg_timestamp(res, idx).map(NaiveSeconds)
    }
}

impl TextCodec for JsonMap {
    const PG_TYPE: &'static str = "jsonb";
    fn column_type() -> ColumnType {
        ColumnType::JsonBinary
    }
    fn encode(&self) -> String {
        // `Display` on `serde_json::Value` is the compact encoding.
        self.0.to_string()
    }
    fn decode(text: &str) -> Option<Self> {
        serde_json::from_str(text).ok().map(JsonMap)
    }
    fn get_pg<I: ColIdx>(res: &QueryResult, idx: I) -> Result<Self, TryGetError> {
        <serde_json::Value as TryGetable>::try_get_by(res, idx).map(JsonMap)
    }
}

fn type_name<T: TextCodec>() -> EnumTypeName {
    EnumTypeName::from(T::PG_TYPE)
}

fn to_value<T: TextCodec>(v: &T) -> Value {
    Value::Enum(OptionEnum::Some(Box::new(Enum {
        type_name: type_name::<T>(),
        value: Cow::Owned(v.encode()),
    })))
}

fn null_value<T: TextCodec>() -> Value {
    Value::Enum(OptionEnum::None(type_name::<T>()))
}

fn from_value<T: TextCodec>(v: Value) -> Result<T, ValueTypeErr> {
    match v {
        Value::Enum(OptionEnum::Some(e)) if *e.type_name == *T::PG_TYPE => T::decode(&e.value),
        Value::String(Some(s)) => T::decode(&s),
        _ => None,
    }
    .ok_or(ValueTypeErr)
}

fn get<T: TextCodec, I: ColIdx>(
    res: &QueryResult,
    idx: I,
    rust_type: &str,
) -> Result<T, TryGetError> {
    if res.try_as_pg_row().is_some() {
        return T::get_pg(res, idx);
    }
    let text = <String as TryGetable>::try_get_by(res, idx)?;
    T::decode(&text).ok_or_else(|| {
        TryGetError::DbErr(DbErr::Type(format!(
            "column {idx:?}: cannot decode {text:?} as {rust_type}"
        )))
    })
}

macro_rules! impl_codec {
    ($($ty:ident),* $(,)?) => {$(
        impl From<$ty> for Value {
            fn from(v: $ty) -> Value {
                to_value(&v)
            }
        }

        impl Nullable for $ty {
            fn null() -> Value {
                null_value::<$ty>()
            }
        }

        impl ValueType for $ty {
            fn try_from(v: Value) -> Result<Self, ValueTypeErr> {
                from_value(v)
            }
            fn type_name() -> String {
                stringify!($ty).to_owned()
            }
            fn array_type() -> ArrayType {
                ArrayType::Enum(Box::new(type_name::<$ty>()))
            }
            fn column_type() -> ColumnType {
                <$ty as TextCodec>::column_type()
            }
        }

        impl TryGetable for $ty {
            fn try_get_by<I: ColIdx>(res: &QueryResult, idx: I) -> Result<Self, TryGetError> {
                get(res, idx, stringify!($ty))
            }
        }

        impl IntoActiveValue<$ty> for $ty {
            fn into_active_value(self) -> sea_orm::ActiveValue<$ty> {
                sea_orm::ActiveValue::Set(self)
            }
        }
    )*};
}

impl_codec!(DbUuid, UtcSeconds, UtcMicros, NaiveSeconds, JsonMap);

/// UUID keys are never generated from an auto-increment id.
impl TryFromU64 for DbUuid {
    fn try_from_u64(_: u64) -> Result<Self, DbErr> {
        Err(DbErr::ConvertFromU64("DbUuid"))
    }
}

#[cfg(test)]
mod tests {
    use chrono::TimeZone as _;

    use super::*;

    fn at(micros: u32) -> DateTime<Utc> {
        Utc.with_ymd_and_hms(2026, 8, 18, 21, 1, 36).unwrap()
            + chrono::Duration::microseconds(i64::from(micros))
    }

    #[test]
    fn encodings_match_elixir() {
        let id = uuid::Uuid::parse_str("B0F2D6E3-12C0-43CF-A867-E0D89DEE7E43").unwrap();
        assert_eq!(DbUuid(id).encode(), "b0f2d6e3-12c0-43cf-a867-e0d89dee7e43");
        assert_eq!(UtcSeconds(at(999_999)).encode(), "2026-08-18T21:01:36Z");
        assert_eq!(UtcMicros(at(0)).encode(), "2026-08-18T21:01:36.000000Z");
        assert_eq!(
            UtcMicros(at(123_456)).encode(),
            "2026-08-18T21:01:36.123456Z"
        );
        assert_eq!(
            NaiveSeconds(at(500_000).naive_utc()).encode(),
            "2026-08-18T21:01:36"
        );
        assert_eq!(
            JsonMap(serde_json::json!({"a": 1, "b": [true]})).encode(),
            r#"{"a":1,"b":[true]}"#
        );
    }

    #[test]
    fn utc_decoding_accepts_variants() {
        for text in [
            "2026-08-18T21:01:36Z",
            "2026-08-18T21:01:36",
            "2026-08-18 21:01:36",
            "2026-08-18T23:01:36+02:00",
        ] {
            assert_eq!(UtcSeconds::decode(text), Some(UtcSeconds(at(0))), "{text}");
        }
        assert_eq!(
            UtcMicros::decode("2026-08-18T21:01:36.123456Z"),
            Some(UtcMicros(at(123_456)))
        );
        assert_eq!(UtcSeconds::decode("not a date"), None);
    }

    #[test]
    fn value_round_trip() {
        let v = UtcMicros(at(42));
        assert_eq!(
            <UtcMicros as ValueType>::try_from(Value::from(v)).ok(),
            Some(v)
        );
        assert_eq!(
            <Option<UtcMicros> as ValueType>::try_from(<UtcMicros as Nullable>::null()).ok(),
            Some(None)
        );
        // A uuid-tagged value is not a timestamp.
        let id = Value::from(DbUuid(uuid::Uuid::nil()));
        assert!(<UtcMicros as ValueType>::try_from(id).is_err());
    }
}

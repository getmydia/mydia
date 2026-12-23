//! Column codecs matching the encodings Elixir's mydia writes.
//!
//! | Type           | Ecto type           | SQLite (TEXT)                 | Postgres       |
//! |----------------|---------------------|-------------------------------|----------------|
//! | [`DbUuid`]       | `binary_id`         | `b0f2d6e3-12c0-...` lowercase | `uuid`         |
//! | [`UtcSeconds`]   | `utc_datetime`      | `2026-08-18T21:01:36Z`        | `timestamp(0)` |
//! | [`UtcMicros`]    | `utc_datetime_usec` | `2026-08-18T21:01:36.123456Z` | `timestamp`    |
//! | [`NaiveSeconds`] | `naive_datetime`    | `2026-08-18T21:01:36`         | `timestamp(0)` |
//! | [`JsonMap`]      | `map`               | compact JSON text             | `jsonb`        |
//! | [`DbDate`]       | `date`              | `2026-08-18`                  | `date`         |
//! | [`TextArray`]    | `{:array, :string}` | JSON array text `["a","b"]`   | `text[]`/`varchar[]` |
//! | [`JsonArray`]    | `{:array, :map}`    | JSON array text `[{..}]`      | `jsonb[]`      |
//! | [`DbFloat`]      | `float`             | REAL, or INTEGER (see below)  | `double precision` |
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
//!
//! # Floats: NUMERIC affinity
//!
//! Every float column in the SQLite baseline is declared `NUMERIC`, so SQLite
//! stores a whole-number REAL (`1.0`) as INTEGER `1`, and sqlx refuses to
//! decode an INTEGER value as `f64`. [`DbFloat`] binds a plain double (the
//! same write Elixir makes) and decodes either storage class. It is not a
//! text codec.
//!
//! # Arrays: the one backend-dependent encoding
//!
//! [`TextArray`] cannot use one text for both backends: Elixir stores a JSON
//! array on SQLite (`["a","b"]`), and Postgres only parses its own array
//! literal (`{"a","b"}`); no built-in cast turns JSON into `text[]`. The type
//! name is the catalog name `_text`, because `SeaQuery` quotes it (`$1::"_text"`)
//! and `"text[]"` is not a type. So a [`TextArray`] carries the encoding it
//! binds with:
//!
//! - read from a row: the row's backend, so read-modify-write needs nothing;
//! - built with [`TextArray::new`]: JSON (SQLite). Entities with array columns
//!   re-encode set values in `ActiveModelBehavior::before_save` with
//!   [`encode_for_backend`], which covers `insert`, `update` and `save`.
//!
//! [`JsonArray`] works the same way (`jsonb[]`, type name `_jsonb`, an
//! array literal of JSON texts).
//!
//! Writes that bypass `before_save` (`Entity::insert`, `insert_many`,
//! `update_many`) and filters on an array column bind JSON, which Postgres
//! rejects ("malformed array literal"): they fail loudly, never store a wrong
//! encoding. Encoding equality is ignored by `PartialEq`.

use std::borrow::Cow;

use chrono::{DateTime, NaiveDate, NaiveDateTime, SecondsFormat, SubsecRound as _, Utc};
use sea_orm::sea_query::{
    ArrayType, ColumnType, Enum, EnumTypeName, Nullable, OptionEnum, ValueType, ValueTypeErr,
};
use sea_orm::sqlx::Row as _;
use sea_orm::{
    ActiveValue, ColIdx, DbBackend, DbErr, IntoActiveValue, QueryResult, TryFromU64, TryGetError,
    TryGetable, Value,
};

/// A UUID primary or foreign key (Ecto `binary_id`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct DbUuid(pub uuid::Uuid);

/// Ecto `utc_datetime`: whole seconds.
///
/// The timestamp codecs ([`UtcSeconds`], [`UtcMicros`], [`NaiveSeconds`])
/// hold exactly what their column stores: every constructor ([`new`](Self::new),
/// `From`) and every decode truncates to the column's precision, so a value
/// equals itself read back on either backend (Postgres would otherwise round
/// where SQLite truncates). Read the inner value with `get()`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct UtcSeconds(DateTime<Utc>);

/// Ecto `utc_datetime_usec`: microseconds. See [`UtcSeconds`] on truncation.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct UtcMicros(DateTime<Utc>);

/// Ecto `naive_datetime`: whole seconds, no zone. See [`UtcSeconds`] on
/// truncation.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct NaiveSeconds(NaiveDateTime);

macro_rules! truncating_timestamp {
    ($ty:ident, $inner:ty, $digits:expr, $what:literal) => {
        impl $ty {
            #[doc = concat!("`at` truncated to ", $what, ".")]
            pub fn new(at: $inner) -> Self {
                Self(at.trunc_subsecs($digits))
            }

            /// The stored value.
            pub fn get(self) -> $inner {
                self.0
            }
        }

        impl From<$inner> for $ty {
            fn from(at: $inner) -> Self {
                Self::new(at)
            }
        }
    };
}

truncating_timestamp!(UtcSeconds, DateTime<Utc>, 0, "whole seconds");
truncating_timestamp!(UtcMicros, DateTime<Utc>, 6, "microseconds");
truncating_timestamp!(NaiveSeconds, NaiveDateTime, 0, "whole seconds");

/// Ecto `map`: any JSON value.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct JsonMap(pub serde_json::Value);

/// Ecto `date`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct DbDate(pub NaiveDate);

/// Ecto `{:array, :string}`. See the module docs: the encoding it binds with
/// depends on the backend, so new values must pass through
/// [`encode_for_backend`] before a Postgres write.
#[derive(Clone, Debug, Default)]
pub struct TextArray {
    items: Vec<String>,
    postgres: bool,
}

impl TextArray {
    /// An array that binds as JSON until [`encode_for_backend`] says otherwise.
    pub fn new(items: Vec<String>) -> Self {
        TextArray {
            items,
            postgres: false,
        }
    }

    /// The elements.
    pub fn items(&self) -> &[String] {
        &self.items
    }

    /// The elements, by value.
    pub fn into_items(self) -> Vec<String> {
        self.items
    }

    /// The same elements, bound in `backend`'s encoding.
    #[must_use]
    pub fn for_backend(mut self, backend: DbBackend) -> Self {
        self.postgres = backend == DbBackend::Postgres;
        self
    }
}

impl From<Vec<String>> for TextArray {
    fn from(items: Vec<String>) -> Self {
        TextArray::new(items)
    }
}

impl PartialEq for TextArray {
    fn eq(&self, other: &Self) -> bool {
        self.items == other.items
    }
}

impl Eq for TextArray {}

impl std::hash::Hash for TextArray {
    fn hash<H: std::hash::Hasher>(&self, state: &mut H) {
        self.items.hash(state);
    }
}

/// An array column value ([`TextArray`] or `Option<TextArray>`).
pub trait ArrayColumn {
    /// Re-encodes the value for `backend`.
    fn encode_for(&mut self, backend: DbBackend);
}

impl ArrayColumn for TextArray {
    fn encode_for(&mut self, backend: DbBackend) {
        self.postgres = backend == DbBackend::Postgres;
    }
}

impl ArrayColumn for Option<TextArray> {
    fn encode_for(&mut self, backend: DbBackend) {
        if let Some(v) = self {
            v.encode_for(backend);
        }
    }
}

/// Ecto `{:array, :map}` (Oban's `errors`): a JSON array on SQLite,
/// `jsonb[]` on Postgres. Like [`TextArray`] it carries the encoding it binds
/// with: read from a row, the row's backend; built with [`JsonArray::new`],
/// JSON (SQLite) until [`JsonArray::for_backend`].
#[derive(Clone, Debug, Default)]
pub struct JsonArray {
    items: Vec<serde_json::Value>,
    postgres: bool,
}

impl JsonArray {
    /// An array that binds as JSON until [`JsonArray::for_backend`].
    pub fn new(items: Vec<serde_json::Value>) -> Self {
        JsonArray {
            items,
            postgres: false,
        }
    }

    /// The elements.
    pub fn items(&self) -> &[serde_json::Value] {
        &self.items
    }

    /// The elements, by value.
    pub fn into_items(self) -> Vec<serde_json::Value> {
        self.items
    }

    /// The same elements, bound in `backend`'s encoding.
    #[must_use]
    pub fn for_backend(mut self, backend: DbBackend) -> Self {
        self.postgres = backend == DbBackend::Postgres;
        self
    }
}

impl PartialEq for JsonArray {
    fn eq(&self, other: &Self) -> bool {
        self.items == other.items
    }
}

impl ArrayColumn for JsonArray {
    fn encode_for(&mut self, backend: DbBackend) {
        self.postgres = backend == DbBackend::Postgres;
    }
}

/// Re-encodes a set array column for `backend`. Call it for every array
/// column in the entity's `ActiveModelBehavior::before_save`.
pub fn encode_for_backend<T: ArrayColumn + Into<Value>>(
    value: &mut ActiveValue<T>,
    backend: DbBackend,
) {
    if let ActiveValue::Set(v) | ActiveValue::Unchanged(v) = value {
        v.encode_for(backend);
    }
}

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
        // Whole seconds already (see `new`); `Secs` prints no fraction.
        self.0.to_rfc3339_opts(SecondsFormat::Secs, true)
    }
    fn decode(text: &str) -> Option<Self> {
        parse_utc(text).map(UtcSeconds::new)
    }
    fn get_pg<I: ColIdx>(res: &QueryResult, idx: I) -> Result<Self, TryGetError> {
        pg_timestamp(res, idx).map(|n| UtcSeconds::new(n.and_utc()))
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
        parse_utc(text).map(UtcMicros::new)
    }
    fn get_pg<I: ColIdx>(res: &QueryResult, idx: I) -> Result<Self, TryGetError> {
        pg_timestamp(res, idx).map(|n| UtcMicros::new(n.and_utc()))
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
        parse_naive(text).map(NaiveSeconds::new)
    }
    fn get_pg<I: ColIdx>(res: &QueryResult, idx: I) -> Result<Self, TryGetError> {
        pg_timestamp(res, idx).map(NaiveSeconds::new)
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

impl TextCodec for DbDate {
    const PG_TYPE: &'static str = "date";
    fn column_type() -> ColumnType {
        ColumnType::Date
    }
    fn encode(&self) -> String {
        self.0.format("%Y-%m-%d").to_string()
    }
    fn decode(text: &str) -> Option<Self> {
        NaiveDate::parse_from_str(text, "%Y-%m-%d").ok().map(DbDate)
    }
    fn get_pg<I: ColIdx>(res: &QueryResult, idx: I) -> Result<Self, TryGetError> {
        <NaiveDate as TryGetable>::try_get_by(res, idx).map(DbDate)
    }
}

impl TextCodec for TextArray {
    // The catalog name of `text[]`; assignable to `varchar[]` columns too.
    const PG_TYPE: &'static str = "_text";
    fn column_type() -> ColumnType {
        ColumnType::Array(std::sync::Arc::new(ColumnType::Text))
    }
    fn encode(&self) -> String {
        if self.postgres {
            pg_array_literal(&self.items)
        } else {
            serde_json::Value::from(self.items.clone()).to_string()
        }
    }
    fn decode(text: &str) -> Option<Self> {
        if let Ok(items) = serde_json::from_str::<Vec<String>>(text) {
            return Some(TextArray::new(items));
        }
        parse_pg_array_literal(text).map(|items| TextArray {
            items,
            postgres: true,
        })
    }
    fn get_pg<I: ColIdx>(res: &QueryResult, idx: I) -> Result<Self, TryGetError> {
        let Some(row) = res.try_as_pg_row() else {
            return Err(TryGetError::DbErr(DbErr::Type("not a Postgres row".into())));
        };
        match row.try_get::<Option<Vec<String>>, _>(idx.as_sqlx_postgres_index()) {
            Ok(Some(items)) => Ok(TextArray {
                items,
                postgres: true,
            }),
            Ok(None) => Err(TryGetError::Null(format!("{idx:?}"))),
            Err(err) => Err(TryGetError::DbErr(DbErr::Type(format!(
                "column {idx:?}: cannot decode as TextArray: {err}"
            )))),
        }
    }
}

impl TextCodec for JsonArray {
    const PG_TYPE: &'static str = "_jsonb";
    fn column_type() -> ColumnType {
        ColumnType::Array(std::sync::Arc::new(ColumnType::JsonBinary))
    }
    fn encode(&self) -> String {
        if self.postgres {
            let texts: Vec<String> = self.items.iter().map(ToString::to_string).collect();
            pg_array_literal(&texts)
        } else {
            serde_json::Value::from(self.items.clone()).to_string()
        }
    }
    fn decode(text: &str) -> Option<Self> {
        if let Ok(items) = serde_json::from_str::<Vec<serde_json::Value>>(text) {
            return Some(JsonArray::new(items));
        }
        let items = parse_pg_array_literal(text)?
            .iter()
            .map(|t| serde_json::from_str(t).ok())
            .collect::<Option<Vec<_>>>()?;
        Some(JsonArray {
            items,
            postgres: true,
        })
    }
    fn get_pg<I: ColIdx>(res: &QueryResult, idx: I) -> Result<Self, TryGetError> {
        let Some(row) = res.try_as_pg_row() else {
            return Err(TryGetError::DbErr(DbErr::Type("not a Postgres row".into())));
        };
        match row.try_get::<Option<Vec<serde_json::Value>>, _>(idx.as_sqlx_postgres_index()) {
            Ok(Some(items)) => Ok(JsonArray {
                items,
                postgres: true,
            }),
            Ok(None) => Err(TryGetError::Null(format!("{idx:?}"))),
            Err(err) => Err(TryGetError::DbErr(DbErr::Type(format!(
                "column {idx:?}: cannot decode as JsonArray: {err}"
            )))),
        }
    }
}

/// `{"a","b \"c\""}`: every element quoted, `\` and `"` backslash-escaped.
fn pg_array_literal(items: &[String]) -> String {
    let quoted: Vec<String> = items
        .iter()
        .map(|s| format!("\"{}\"", s.replace('\\', "\\\\").replace('"', "\\\"")))
        .collect();
    format!("{{{}}}", quoted.join(","))
}

/// Parses a one-dimensional Postgres array literal of non-NULL elements.
fn parse_pg_array_literal(text: &str) -> Option<Vec<String>> {
    let inner = text.trim().strip_prefix('{')?.strip_suffix('}')?;
    let mut items = Vec::new();
    let mut chars = inner.chars().peekable();
    if chars.peek().is_none() {
        return Some(items);
    }
    loop {
        while chars.next_if(|c| c.is_whitespace()).is_some() {}
        let mut item = String::new();
        if chars.next_if_eq(&'"').is_some() {
            loop {
                match chars.next()? {
                    '"' => break,
                    '\\' => item.push(chars.next()?),
                    c => item.push(c),
                }
            }
        } else {
            while let Some(c) = chars.next_if(|c| *c != ',') {
                if matches!(c, '{' | '}' | '"') {
                    return None;
                }
                item.push(c);
            }
            item.truncate(item.trim_end().len());
            if item.eq_ignore_ascii_case("NULL") {
                return None;
            }
        }
        items.push(item);
        while chars.next_if(|c| c.is_whitespace()).is_some() {}
        match chars.next() {
            None => return Some(items),
            Some(',') => {}
            Some(_) => return None,
        }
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

impl_codec!(
    DbUuid,
    UtcSeconds,
    UtcMicros,
    NaiveSeconds,
    JsonMap,
    DbDate,
    TextArray,
    JsonArray,
);

/// Ecto `:float` on a column SQLite declares `NUMERIC`. See the module docs.
#[derive(Clone, Copy, Debug, Default, PartialEq, PartialOrd)]
pub struct DbFloat(pub f64);

impl From<DbFloat> for Value {
    fn from(v: DbFloat) -> Value {
        Value::Double(Some(v.0))
    }
}

impl Nullable for DbFloat {
    fn null() -> Value {
        Value::Double(None)
    }
}

impl ValueType for DbFloat {
    fn try_from(v: Value) -> Result<Self, ValueTypeErr> {
        <f64 as ValueType>::try_from(v).map(DbFloat)
    }
    fn type_name() -> String {
        "DbFloat".to_owned()
    }
    fn array_type() -> ArrayType {
        ArrayType::Double
    }
    fn column_type() -> ColumnType {
        ColumnType::Double
    }
}

impl TryGetable for DbFloat {
    fn try_get_by<I: ColIdx>(res: &QueryResult, idx: I) -> Result<Self, TryGetError> {
        match <f64 as TryGetable>::try_get_by(res, idx) {
            Ok(v) => Ok(DbFloat(v)),
            Err(TryGetError::DbErr(err)) if res.try_as_pg_row().is_none() => {
                // A whole number stored as INTEGER under NUMERIC affinity.
                match <i64 as TryGetable>::try_get_by(res, idx) {
                    #[expect(
                        clippy::cast_precision_loss,
                        reason = "SQLite only stores integers it converted from a REAL"
                    )]
                    Ok(v) => Ok(DbFloat(v as f64)),
                    Err(_) => Err(TryGetError::DbErr(err)),
                }
            }
            Err(err) => Err(err),
        }
    }
}

impl IntoActiveValue<DbFloat> for DbFloat {
    fn into_active_value(self) -> ActiveValue<DbFloat> {
        ActiveValue::Set(self)
    }
}

/// Text Elixir declares as an Ecto `:binary` field: `ecto_sqlite3` binds it
/// as a BLOB, `Postgrex` as text. Reads take either; writes bind text, so
/// compare on `SQLite` through [`BinaryText::eq_any`].
#[derive(Clone, Debug, Default, PartialEq, Eq, Hash)]
pub struct BinaryText(pub String);

impl BinaryText {
    /// `column` equals `text`, however the row stored it.
    pub fn eq_any<C: sea_orm::ColumnTrait>(
        column: C,
        text: &str,
    ) -> sea_orm::sea_query::SimpleExpr {
        use sea_orm::sea_query::ExprTrait as _;
        column
            .into_expr()
            .cast_as(sea_orm::sea_query::Alias::new("TEXT"))
            .eq(text)
    }
}

impl From<BinaryText> for Value {
    fn from(v: BinaryText) -> Value {
        v.0.into()
    }
}

impl Nullable for BinaryText {
    fn null() -> Value {
        <String as Nullable>::null()
    }
}

impl ValueType for BinaryText {
    fn try_from(v: Value) -> Result<Self, ValueTypeErr> {
        <String as ValueType>::try_from(v).map(BinaryText)
    }
    fn type_name() -> String {
        "BinaryText".to_owned()
    }
    fn array_type() -> ArrayType {
        ArrayType::String
    }
    fn column_type() -> ColumnType {
        ColumnType::Text
    }
}

impl TryGetable for BinaryText {
    fn try_get_by<I: ColIdx>(res: &QueryResult, idx: I) -> Result<Self, TryGetError> {
        match <String as TryGetable>::try_get_by(res, idx) {
            Ok(v) => Ok(BinaryText(v)),
            Err(TryGetError::DbErr(err)) if res.try_as_pg_row().is_none() => {
                match <Vec<u8> as TryGetable>::try_get_by(res, idx) {
                    Ok(bytes) => Ok(BinaryText(String::from_utf8_lossy(&bytes).into_owned())),
                    Err(_) => Err(TryGetError::DbErr(err)),
                }
            }
            Err(err) => Err(err),
        }
    }
}

impl IntoActiveValue<BinaryText> for BinaryText {
    fn into_active_value(self) -> ActiveValue<BinaryText> {
        ActiveValue::Set(self)
    }
}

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
        assert_eq!(
            UtcSeconds::new(at(999_999)).encode(),
            "2026-08-18T21:01:36Z"
        );
        assert_eq!(
            UtcMicros::new(at(0)).encode(),
            "2026-08-18T21:01:36.000000Z"
        );
        assert_eq!(
            UtcMicros::new(at(123_456)).encode(),
            "2026-08-18T21:01:36.123456Z"
        );
        assert_eq!(
            NaiveSeconds::new(at(500_000).naive_utc()).encode(),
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
            assert_eq!(
                UtcSeconds::decode(text),
                Some(UtcSeconds::new(at(0))),
                "{text}"
            );
        }
        assert_eq!(
            UtcMicros::decode("2026-08-18T21:01:36.123456Z"),
            Some(UtcMicros::new(at(123_456)))
        );
        assert_eq!(UtcSeconds::decode("not a date"), None);
    }

    #[test]
    fn date_encoding() {
        let d = DbDate(NaiveDate::from_ymd_opt(2026, 8, 1).unwrap());
        assert_eq!(d.encode(), "2026-08-01");
        assert_eq!(DbDate::decode("2026-08-01"), Some(d));
        assert_eq!(DbDate::decode("2026-08-01T00:00:00Z"), None);
    }

    #[test]
    fn array_encodings() {
        let items = vec!["a".to_owned(), r#"b "q" \ ,{}"#.to_owned(), String::new()];
        let json = TextArray::new(items.clone());
        assert_eq!(json.encode(), r#"["a","b \"q\" \\ ,{}",""]"#);
        let pg = json.clone().for_backend(DbBackend::Postgres);
        assert_eq!(pg.encode(), r#"{"a","b \"q\" \\ ,{}",""}"#);
        assert_eq!(json, pg, "equality ignores the encoding");
        for text in [json.encode(), pg.encode()] {
            assert_eq!(
                TextArray::decode(&text).map(TextArray::into_items),
                Some(items.clone())
            );
        }
        assert_eq!(TextArray::new(vec![]).encode(), "[]");
        assert_eq!(
            TextArray::new(vec![])
                .for_backend(DbBackend::Postgres)
                .encode(),
            "{}"
        );
        assert_eq!(
            TextArray::decode("{}").map(TextArray::into_items),
            Some(vec![])
        );
        assert_eq!(
            TextArray::decode("{a, b}").map(TextArray::into_items),
            Some(vec!["a".to_owned(), "b".to_owned()])
        );
        assert_eq!(TextArray::decode("{a,NULL}"), None);
        assert_eq!(TextArray::decode("[1,2]"), None);
        assert_eq!(TextArray::decode("not an array"), None);
    }

    #[test]
    fn encode_for_backend_reencodes_set_values() {
        let mut v = ActiveValue::Set(TextArray::new(vec!["a".to_owned()]));
        encode_for_backend(&mut v, DbBackend::Postgres);
        let Some(Value::Enum(OptionEnum::Some(e))) = v.into_value() else {
            panic!("not an enum value");
        };
        assert_eq!((&*e.type_name, &*e.value), ("_text", r#"{"a"}"#));
        let mut none: ActiveValue<Option<TextArray>> = ActiveValue::Set(None);
        encode_for_backend(&mut none, DbBackend::Postgres);
        assert_eq!(none, ActiveValue::Set(None));
    }

    #[test]
    fn utc_micros_reads_sqlite_trigger_format() {
        // `strftime('%Y-%m-%d %H:%M:%f', 'now')`, written by the
        // `media_item_revisions` triggers.
        assert_eq!(
            UtcMicros::decode("2026-08-18 21:01:36.123"),
            Some(UtcMicros::new(at(123_000)))
        );
    }

    #[test]
    fn timestamps_truncate_to_column_precision() {
        let nanos = at(123_456) + chrono::Duration::nanoseconds(789);
        assert_eq!(UtcSeconds::new(nanos).get(), at(0));
        assert_eq!(UtcSeconds::from(nanos), UtcSeconds::new(at(0)));
        assert_eq!(UtcMicros::new(nanos).get(), at(123_456));
        assert_eq!(UtcMicros::from(nanos), UtcMicros::new(at(123_456)));
        assert_eq!(
            NaiveSeconds::new(nanos.naive_utc()).get(),
            at(0).naive_utc()
        );
        // Decoding truncates too: extra digits never survive a read.
        assert_eq!(
            UtcSeconds::decode("2026-08-18T21:01:36.9Z"),
            Some(UtcSeconds::new(at(0)))
        );
        assert_eq!(
            UtcMicros::decode("2026-08-18T21:01:36.123456789Z"),
            Some(UtcMicros::new(at(123_456)))
        );
        assert_eq!(
            NaiveSeconds::decode("2026-08-18T21:01:36.5"),
            Some(NaiveSeconds::new(at(0).naive_utc()))
        );
    }

    #[test]
    fn value_round_trip() {
        let v = UtcMicros::new(at(42));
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

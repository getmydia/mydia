//! Crash reports, stored in `ErrorTracker`'s tables the way `error_tracker` 0.9.0
//! writes them (`ErrorTracker.report/3`, `Error.new/3`, `Stacktrace.new/1`,
//! `Occurrence.changeset/2`), and the operations its web UI performs on them
//! (the `/errors` dashboard, Task 24): list, get, the occurrence navigation,
//! resolve, unresolve, mute and unmute.
//!
//! `POST /crashes/report` ([`handler`]) turns a request into a
//! [`CrashReport`]; [`report`] stores it.
//!
//! What `ErrorTracker.report/3` does that leaves no row is not ported: its
//! telemetry events (`[:error_tracker, :error, :new | :unresolved]`,
//! `[:error_tracker, :occurrence, :new]`, which nothing in the relay
//! subscribes to) and the status/muted lookup that only feeds them.

pub mod handler;

use std::fmt::Write as _;

use axum::Router;
use axum::routing::post;
use chrono::{DateTime, Utc};
use mydia_core::error::{Classify, ErrorKind};
use mydia_db::Db;
use mydia_db::types::UtcMicros;
use sea_orm::ActiveValue::{NotSet, Set};
use sea_orm::sea_query::OnConflict;
use sea_orm::{
    ActiveModelTrait as _, ColumnTrait as _, EntityTrait as _, PaginatorTrait as _,
    QueryFilter as _, QueryOrder as _, QuerySelect as _, TransactionTrait as _,
};
use sha2::{Digest as _, Sha256};

use crate::AppState;
use crate::db::entities::{
    error_tracker_errors as errors, error_tracker_occurrences as occurrences,
};
use crate::pairing::json_string;

pub use errors::Model as Error;
pub use occurrences::Model as Occurrence;

/// `POST /crashes/report`.
pub fn routes() -> Router<AppState> {
    Router::new().route("/crashes/report", post(handler::post_crash_report))
}

/// One report, ready for `ErrorTracker.report/3`: the normalized kind and
/// reason, the stack frames and the context already encoded as `ErrorTracker`
/// stores it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CrashReport {
    /// `to_string(kind)`.
    pub kind: String,
    /// The reason as a string (`safe_to_string/1`).
    pub reason: String,
    pub frames: Vec<Frame>,
    /// The context map as JSON text (see [`handler`] for how it is built).
    pub context: String,
    /// `get_breadcrumbs() ++ exception_breadcrumbs(exception)`; empty for
    /// every report the relay receives.
    pub breadcrumbs: Vec<String>,
}

/// One `{module, function, arity, location}` frame as
/// `ErrorTracker.Stacktrace.new/1` casts it. The relay always passes a `nil`
/// module, so `module` and `application` are always `null`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Frame {
    /// `to_string(function)`; blank is cast to `nil` when stored.
    pub function: String,
    /// An integer, as decimal text (Elixir integers have no bound).
    pub arity: String,
    /// `to_string(opts[:file])` (`""` for no file); blank is cast to `nil`.
    pub file: String,
    /// `opts[:line]` cast to an integer, as decimal text.
    pub line: Option<String>,
}

/// A stored frame (`ErrorTracker.Stacktrace.Line`) after Ecto's cast.
#[derive(Debug, Clone, PartialEq, Eq)]
struct StoredFrame {
    function: Option<String>,
    arity: String,
    file: Option<String>,
    line: Option<String>,
}

impl Frame {
    fn cast(&self) -> StoredFrame {
        StoredFrame {
            function: cast_string(&self.function),
            arity: self.arity.clone(),
            file: cast_string(&self.file),
            line: self.line.clone(),
        }
    }
}

/// Ecto `cast/4`'s default `empty_values`: a string that trims to nothing is
/// `nil`.
fn cast_string(value: &str) -> Option<String> {
    (!value.trim().is_empty()).then(|| value.to_owned())
}

/// `ErrorTracker.Error`'s `status`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Status {
    Resolved,
    Unresolved,
}

impl Status {
    pub fn as_str(self) -> &'static str {
        match self {
            Status::Resolved => "resolved",
            Status::Unresolved => "unresolved",
        }
    }

    pub fn parse(value: &str) -> Option<Status> {
        match value {
            "resolved" => Some(Status::Resolved),
            "unresolved" => Some(Status::Unresolved),
            _ => None,
        }
    }
}

/// Why a crash operation failed.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum CrashError {
    /// Input `ErrorTracker` refuses by raising (a blank reason, say): the Elixir
    /// request ends in a 500.
    #[error("invalid crash report: {0}")]
    Invalid(String),
    #[error("error not found")]
    NotFound,
    /// `resolve/1` of an error that is not unresolved, or `unresolve/1` of
    /// one that is not resolved (no function clause matches in Elixir).
    #[error("error is not {0}")]
    WrongStatus(&'static str),
    #[error("database error: {0}")]
    Db(String),
}

impl Classify for CrashError {
    fn kind(&self) -> ErrorKind {
        match self {
            CrashError::Invalid(_) => ErrorKind::Invalid,
            CrashError::NotFound => ErrorKind::NotFound,
            CrashError::WrongStatus(_) => ErrorKind::Conflict,
            CrashError::Db(_) => ErrorKind::Internal,
        }
    }
}

impl From<sea_orm::DbErr> for CrashError {
    fn from(error: sea_orm::DbErr) -> Self {
        CrashError::Db(error.to_string())
    }
}

/// `Stacktrace.source/1` then `Error.new/3`'s `{source_line,
/// source_function}`: the first frame (none is in the `:metadata_relay`
/// application, since the module is always `nil`), or `{"-", "-"}`.
fn source(lines: &[StoredFrame]) -> (String, String) {
    let Some(first) = lines.first() else {
        return ("-".to_owned(), "-".to_owned());
    };
    let source_line = match &first.line {
        Some(line) => format!("{}:{line}", first.file.as_deref().unwrap_or_default()),
        None => "(nofile)".to_owned(),
    };
    let source_function = format!(
        ".{}/{}",
        first.function.as_deref().unwrap_or_default(),
        first.arity
    );
    (source_line, source_function)
}

/// `Error.new/3`: `Base.encode16(:crypto.hash(:sha256, kind <> source_line <>
/// source_function))`, stored as a binary.
pub fn fingerprint(kind: &str, source_line: &str, source_function: &str) -> String {
    let mut hash = Sha256::new();
    hash.update(kind.as_bytes());
    hash.update(source_line.as_bytes());
    hash.update(source_function.as_bytes());
    hash.finalize()
        .iter()
        .fold(String::with_capacity(64), |mut out, b| {
            let _ = write!(out, "{b:02X}");
            out
        })
}

/// The `stacktrace` column: the embedded `Stacktrace` as JSON. The key order
/// is the one the pinned release wrote (an Elixir small map with atom keys).
fn stacktrace_json(lines: &[StoredFrame]) -> String {
    let opt = |v: &Option<String>| v.as_deref().map_or_else(|| "null".to_owned(), json_string);
    let items: Vec<String> = lines
        .iter()
        .map(|l| {
            format!(
                r#"{{"arity":{},"function":{},"line":{},"module":null,"file":{},"application":null}}"#,
                l.arity,
                opt(&l.function),
                l.line.as_deref().unwrap_or("null"),
                opt(&l.file),
            )
        })
        .collect();
    format!(r#"{{"lines":[{}]}}"#, items.join(","))
}

/// The size of the `stacktrace` column `report` would be stored with.
fn stacktrace_bytes(report: &CrashReport) -> usize {
    let lines: Vec<StoredFrame> = report.frames.iter().map(Frame::cast).collect();
    stacktrace_json(&lines).len()
}

/// The `breadcrumbs` column: a JSON array of strings.
fn breadcrumbs_json(breadcrumbs: &[String]) -> String {
    let items: Vec<String> = breadcrumbs.iter().map(|b| json_string(b)).collect();
    format!("[{}]", items.join(","))
}

/// `ErrorTracker.report/3`: upserts the error by fingerprint (a repeat sets
/// `status` back to `unresolved` and moves `last_occurrence_at`; `reason`,
/// `muted` and `updated_at` stay) and inserts an occurrence, in one
/// transaction.
pub async fn report(
    db: &Db,
    input: &CrashReport,
    now: DateTime<Utc>,
) -> Result<Occurrence, CrashError> {
    // `Occurrence.changeset/2`: `validate_required([:reason, :stacktrace])`
    // after the cast; Repo.insert! raises on it.
    if cast_string(&input.reason).is_none() {
        return Err(CrashError::Invalid("reason can't be blank".to_owned()));
    }
    let lines: Vec<StoredFrame> = input.frames.iter().map(Frame::cast).collect();
    let (source_line, source_function) = source(&lines);
    let fingerprint = fingerprint(&input.kind, &source_line, &source_function).into_bytes();
    let at = UtcMicros::new(now);

    let txn = db.conn().begin().await?;
    let row = errors::ActiveModel {
        id: NotSet,
        kind: Set(input.kind.clone()),
        reason: Set(input.reason.clone()),
        source_line: Set(source_line),
        source_function: Set(source_function),
        status: Set(Status::Unresolved.as_str().to_owned()),
        fingerprint: Set(fingerprint.clone()),
        last_occurrence_at: Set(at),
        inserted_at: Set(at),
        updated_at: Set(at),
        muted: Set(false),
    };
    errors::Entity::insert(row)
        .on_conflict(
            OnConflict::column(errors::Column::Fingerprint)
                .update_columns([errors::Column::Status, errors::Column::LastOccurrenceAt])
                .to_owned(),
        )
        .exec_without_returning(&txn)
        .await?;
    let error_id = errors::Entity::find()
        .select_only()
        .column(errors::Column::Id)
        .filter(errors::Column::Fingerprint.eq(fingerprint))
        .into_tuple::<i64>()
        .one(&txn)
        .await?
        .ok_or(CrashError::NotFound)?;
    let occurrence = occurrences::ActiveModel {
        id: NotSet,
        context: Set(input.context.clone()),
        reason: Set(input.reason.clone()),
        stacktrace: Set(stacktrace_json(&lines)),
        error_id: Set(error_id),
        inserted_at: Set(at),
        breadcrumbs: Set(breadcrumbs_json(&input.breadcrumbs)),
    }
    .insert(&txn)
    .await?;
    txn.commit().await?;
    Ok(occurrence)
}

// ---- the web UI's reads (`ErrorTracker.Web.Live.Dashboard`, `Show`) ----

/// Errors per dashboard page (`@per_page`).
pub const PER_PAGE: u64 = 10;
/// Occurrences listed around the shown one (`@occurrences_to_navigate`).
pub const OCCURRENCES_TO_NAVIGATE: u64 = 50;

/// `ErrorTracker.Web.Search`: each field is a substring filter (`LIKE
/// '%value%'`, the value's own `%` and `_` acting as wildcards), `status` an
/// exact match. A blank value is no filter.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Search {
    pub reason: Option<String>,
    pub source_line: Option<String>,
    pub source_function: Option<String>,
    pub status: Option<String>,
}

/// One dashboard page: errors by `last_occurrence_at` descending, each with
/// its occurrence count, and the page count.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ErrorPage {
    pub errors: Vec<(Error, u64)>,
    pub total_pages: u64,
}

/// `Dashboard.paginate_errors/1` for `page` (from 1). A `status` other than
/// `resolved` or `unresolved` is [`CrashError::Invalid`] (Ecto raises
/// `Ecto.Query.CastError`, a 400).
pub async fn list(db: &Db, search: &Search, page: u64) -> Result<ErrorPage, CrashError> {
    use errors::Column as C;
    let mut query = errors::Entity::find();
    let text = |v: &Option<String>| v.as_deref().and_then(cast_string);
    if let Some(status) = text(&search.status) {
        let status = Status::parse(&status)
            .ok_or_else(|| CrashError::Invalid(format!("invalid status {status:?}")))?;
        query = query.filter(C::Status.eq(status.as_str()));
    }
    for (column, value) in [
        (C::Reason, &search.reason),
        (C::SourceLine, &search.source_line),
        (C::SourceFunction, &search.source_function),
    ] {
        if let Some(value) = text(value) {
            query = query.filter(column.like(format!("%{value}%")));
        }
    }
    let total = query.clone().count(db.conn()).await?;
    let errors = query
        .order_by_desc(C::LastOccurrenceAt)
        .offset(page.saturating_sub(1) * PER_PAGE)
        .limit(PER_PAGE)
        .all(db.conn())
        .await?;
    let mut out = Vec::with_capacity(errors.len());
    for error in errors {
        let count = occurrences::Entity::find()
            .filter(occurrences::Column::ErrorId.eq(error.id))
            .count(db.conn())
            .await?;
        out.push((error, count));
    }
    Ok(ErrorPage {
        errors: out,
        total_pages: total.div_ceil(PER_PAGE),
    })
}

/// How many errors there are of each status.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct StatusCounts {
    pub unresolved: u64,
    pub resolved: u64,
}

pub async fn status_counts(db: &Db) -> Result<StatusCounts, CrashError> {
    let count = async |status: Status| {
        errors::Entity::find()
            .filter(errors::Column::Status.eq(status.as_str()))
            .count(db.conn())
            .await
    };
    Ok(StatusCounts {
        unresolved: count(Status::Unresolved).await?,
        resolved: count(Status::Resolved).await?,
    })
}

/// `Repo.get(Error, id)`.
pub async fn get(db: &Db, error_id: i64) -> Result<Error, CrashError> {
    errors::Entity::find_by_id(error_id)
        .one(db.conn())
        .await?
        .ok_or(CrashError::NotFound)
}

/// `Show.handle_params/3`: the error's occurrence `occurrence_id`
/// ([`CrashError::NotFound`] if it is not one of the error's), or its latest
/// (`None` when it has none).
pub async fn occurrence(
    db: &Db,
    error_id: i64,
    occurrence_id: Option<i64>,
) -> Result<Option<Occurrence>, CrashError> {
    use occurrences::Column as C;
    let query = occurrences::Entity::find().filter(C::ErrorId.eq(error_id));
    match occurrence_id {
        Some(id) => query
            .filter(C::Id.eq(id))
            .one(db.conn())
            .await?
            .map(Some)
            .ok_or(CrashError::NotFound),
        None => Ok(query.order_by_desc(C::Id).one(db.conn()).await?),
    }
}

/// An occurrence in the navigation list (`select([:id, :error_id,
/// :inserted_at])`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct OccurrenceRef {
    pub id: i64,
    pub error_id: i64,
    pub inserted_at: UtcMicros,
}

/// `Show.load_related_occurrences/1`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Related {
    /// Up to [`OCCURRENCES_TO_NAVIGATE`] occurrences around the current one,
    /// current included, newest first.
    pub occurrences: Vec<OccurrenceRef>,
    pub total: u64,
    /// The next newer occurrence.
    pub next: Option<OccurrenceRef>,
    /// The next older occurrence.
    pub prev: Option<OccurrenceRef>,
}

/// `Show.load_related_occurrences/1` around `current`.
pub async fn related(db: &Db, current: &Occurrence) -> Result<Related, CrashError> {
    use occurrences::Column as C;
    let base = || occurrences::Entity::find().filter(C::ErrorId.eq(current.error_id));
    let half = OCCURRENCES_TO_NAVIGATE / 2;
    let previous_count = base().filter(C::Id.lt(current.id)).count(db.conn()).await?;
    let next_count = base().filter(C::Id.gt(current.id)).count(db.conn()).await?;
    let (previous_limit, next_limit) = if previous_count < half && next_count < half {
        (previous_count, next_count)
    } else if previous_count < half {
        (previous_count, OCCURRENCES_TO_NAVIGATE - previous_count - 1)
    } else if next_count < half {
        (OCCURRENCES_TO_NAVIGATE - next_count - 1, next_count)
    } else {
        (half, half)
    };
    let refs = |rows: Vec<Occurrence>| -> Vec<OccurrenceRef> { rows.iter().map(to_ref).collect() };
    let newer = refs(
        base()
            .filter(C::Id.gt(current.id))
            .order_by_desc(C::Id)
            .limit(next_limit)
            .all(db.conn())
            .await?,
    );
    let older = refs(
        base()
            .filter(C::Id.lt(current.id))
            .order_by_desc(C::Id)
            .limit(previous_limit)
            .all(db.conn())
            .await?,
    );
    // `[next, current, previous] |> List.flatten() |> Enum.reverse()`.
    let mut list: Vec<OccurrenceRef> = newer;
    list.push(to_ref(current));
    list.extend(older);
    list.reverse();
    let total = base().count(db.conn()).await?;
    let next = base()
        .filter(C::Id.gt(current.id))
        .order_by_asc(C::Id)
        .one(db.conn())
        .await?
        .as_ref()
        .map(to_ref);
    let prev = base()
        .filter(C::Id.lt(current.id))
        .order_by_desc(C::Id)
        .one(db.conn())
        .await?
        .as_ref()
        .map(to_ref);
    Ok(Related {
        occurrences: list,
        total,
        next,
        prev,
    })
}

fn to_ref(o: &Occurrence) -> OccurrenceRef {
    OccurrenceRef {
        id: o.id,
        error_id: o.error_id,
        inserted_at: o.inserted_at,
    }
}

// ---- the web UI's writes ----

/// `ErrorTracker.resolve/1`: an unresolved error becomes resolved
/// (`updated_at` moves).
pub async fn resolve(db: &Db, error_id: i64, now: DateTime<Utc>) -> Result<Error, CrashError> {
    set_status(db, error_id, Status::Unresolved, Status::Resolved, now).await
}

/// `ErrorTracker.unresolve/1`: a resolved error becomes unresolved.
pub async fn unresolve(db: &Db, error_id: i64, now: DateTime<Utc>) -> Result<Error, CrashError> {
    set_status(db, error_id, Status::Resolved, Status::Unresolved, now).await
}

/// `ErrorTracker.mute/1`: new occurrences are still stored. Muting a muted
/// error changes nothing (an empty changeset is not written).
pub async fn mute(db: &Db, error_id: i64, now: DateTime<Utc>) -> Result<Error, CrashError> {
    set_muted(db, error_id, true, now).await
}

/// `ErrorTracker.unmute/1`.
pub async fn unmute(db: &Db, error_id: i64, now: DateTime<Utc>) -> Result<Error, CrashError> {
    set_muted(db, error_id, false, now).await
}

async fn set_status(
    db: &Db,
    error_id: i64,
    from: Status,
    to: Status,
    now: DateTime<Utc>,
) -> Result<Error, CrashError> {
    let error = get(db, error_id).await?;
    if error.status != from.as_str() {
        return Err(CrashError::WrongStatus(from.as_str()));
    }
    let mut row: errors::ActiveModel = error.into();
    row.status = Set(to.as_str().to_owned());
    row.updated_at = Set(UtcMicros::new(now));
    Ok(row.update(db.conn()).await?)
}

async fn set_muted(
    db: &Db,
    error_id: i64,
    muted: bool,
    now: DateTime<Utc>,
) -> Result<Error, CrashError> {
    let error = get(db, error_id).await?;
    if error.muted == muted {
        return Ok(error);
    }
    let mut row: errors::ActiveModel = error.into();
    row.muted = Set(muted);
    row.updated_at = Set(UtcMicros::new(now));
    Ok(row.update(db.conn()).await?)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn line(
        function: Option<&str>,
        arity: &str,
        file: Option<&str>,
        l: Option<&str>,
    ) -> StoredFrame {
        StoredFrame {
            function: function.map(str::to_owned),
            arity: arity.to_owned(),
            file: file.map(str::to_owned),
            line: l.map(str::to_owned),
        }
    }

    #[test]
    fn source_follows_error_new() {
        assert_eq!(source(&[]), ("-".into(), "-".into()));
        assert_eq!(
            source(&[line(Some("f/x"), "0", None, Some("3"))]),
            (":3".into(), ".f/x/0".into())
        );
        assert_eq!(
            source(&[line(None, "0", Some("b.ex"), None)]),
            ("(nofile)".into(), "./0".into())
        );
    }

    /// Fingerprints the pinned relay stored for the same inputs (probe at
    /// the pin, see the task report).
    #[test]
    fn fingerprints_match_error_tracker() {
        assert_eq!(
            fingerprint("42", "-", "-"),
            "8F1726DB0A1CDEF18F20788C64513F8DA842F13304742EB0DE03124A21EAD8AB"
        );
        assert_eq!(
            fingerprint("", "a.ex:7", ".unknown/0"),
            "1C37720E416B440B320F2DFDA37FEB94666F2F4DD5713FCA5E1C3603264F1FC0"
        );
        assert_eq!(
            fingerprint("E", "m.ex:-2", ".X.h/3"),
            "7E7B276EEBD760BA4C736D808B9ADAA4A3C5BE651E5E668A17F2D470AB5B34FC"
        );
    }

    #[test]
    fn stacktrace_json_matches_the_pinned_key_order() {
        assert_eq!(
            stacktrace_json(&[line(Some("X.h"), "3", None, Some("-2"))]),
            r#"{"lines":[{"arity":3,"function":"X.h","line":-2,"module":null,"file":null,"application":null}]}"#
        );
        assert_eq!(stacktrace_json(&[]), r#"{"lines":[]}"#);
        assert_eq!(breadcrumbs_json(&[]), "[]");
    }
}

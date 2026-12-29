//! `/errors`: the error list, an error and one of its occurrences. What they
//! show and do is `ErrorTracker.Web` 0.9.0's dashboard (`Live.Dashboard`,
//! `Live.Show`), which Elixir mounted here; the look is the relay dashboard's.
//! The `LiveView` events become HTTP (spec section 7):
//!
//! - `search` is a GET form (`reason`, `source_line`, `source_function`,
//!   `status` query parameters, as `push_patch` put them in the URL), the
//!   status also a row of tabs;
//! - `next-page` and `prev-page` are links with a `page` parameter (the
//!   `LiveView` kept the page in the socket);
//! - `occurrence_navigation` is a link or a script to
//!   `/errors/:id/:occurrence_id`;
//! - `resolve`, `unresolve`, `mute` and `unmute` are `POST
//!   /errors/:id/{resolve,unresolve,mute,unmute}` forms answered 303 back to
//!   the page they were sent from (`from`, `page`, `occurrence_id` and the
//!   search fields travel as hidden fields).
//!
//! An unknown error or occurrence is a 404 (`Repo.get!`), an id that is not an
//! integer a 400 (`Ecto.Query.CastError`). Resolving a resolved error (a stale
//! page) is a `FunctionClauseError` that crashes the `LiveView`; here nothing
//! changes and the page is shown again.

use askama::Template;
use axum::body::Bytes;
use axum::extract::{Path, RawQuery, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse as _, Redirect, Response};
use axum::routing::get;
use mydia_db::types::UtcMicros;
use serde_json::Value;

use super::feedback::{pairs, param};
use super::{Section, Shell, Tab, When, error_page, render};
use crate::AppState;
use crate::crashes::{self, CrashError, Occurrence, Search};

/// `Application.fetch_env!(:error_tracker, :otp_app)`.
const OTP_APP: &str = "metadata_relay";

/// `Helpers.sanitize_module/1`.
pub(super) fn sanitize_module(value: &str) -> String {
    value.strip_prefix("Elixir.").unwrap_or(value).to_owned()
}

/// `Helpers.format_datetime/1`: `Calendar.strftime(dt, "%c %Z")`.
fn format_datetime(at: UtcMicros) -> String {
    at.get().format("%Y-%m-%d %H:%M:%S UTC").to_string()
}

/// Ecto's integer cast of a path parameter.
fn parse_id(raw: &str) -> Result<i64, Response> {
    raw.parse::<i64>()
        .map_err(|_| error_page(StatusCode::BAD_REQUEST, true))
}

fn crash_response(error: &CrashError) -> Response {
    match error {
        CrashError::NotFound => error_page(StatusCode::NOT_FOUND, true),
        CrashError::Invalid(_) => error_page(StatusCode::BAD_REQUEST, true),
        CrashError::WrongStatus(_) | CrashError::Db(_) => {
            tracing::error!(%error, "errors dashboard failed");
            error_page(StatusCode::INTERNAL_SERVER_ERROR, true)
        }
    }
}

/// The search fields of a request (`Search.from_params/1`), as strings.
fn search_from(params: &[(String, String)]) -> Search {
    let field = |name: &str| param(params, name).filter(|v| !v.is_empty());
    Search {
        reason: field("reason"),
        source_line: field("source_line"),
        source_function: field("source_function"),
        status: field("status"),
    }
}

/// The search as `URI.encode_query/1` writes it: the keys that are set, in
/// the map's (alphabetical) order.
fn search_pairs(search: &Search) -> Vec<(&'static str, String)> {
    [
        ("reason", &search.reason),
        ("source_function", &search.source_function),
        ("source_line", &search.source_line),
        ("status", &search.status),
    ]
    .into_iter()
    .filter_map(|(name, value)| value.clone().map(|v| (name, v)))
    .collect()
}

fn with_query(path: &str, pairs: &[(&str, String)]) -> String {
    if pairs.is_empty() {
        return path.to_owned();
    }
    let query = url::form_urlencoded::Serializer::new(String::new())
        .extend_pairs(pairs)
        .finish();
    format!("{path}?{query}")
}

/// What a POST needs to send the browser back where it was.
struct Return {
    from_show: bool,
    page: u64,
    occurrence_id: Option<String>,
    search: Search,
}

impl Return {
    fn from_form(form: &[(String, String)]) -> Return {
        Return {
            from_show: param(form, "from").as_deref() == Some("show"),
            page: page_of(param(form, "page").as_deref()),
            occurrence_id: param(form, "occurrence_id").filter(|v| !v.is_empty()),
            search: search_from(form),
        }
    }

    fn location(&self, error_id: i64) -> String {
        let mut query = search_pairs(&self.search);
        if self.from_show {
            let path = match &self.occurrence_id {
                Some(occurrence) => format!("/errors/{error_id}/{occurrence}"),
                None => format!("/errors/{error_id}"),
            };
            return with_query(&path, &query);
        }
        if self.page > 1 {
            query.push(("page", self.page.to_string()));
        }
        with_query("/errors", &query)
    }
}

/// The `page` parameter: 1 when it is missing or not a positive integer.
fn page_of(value: Option<&str>) -> u64 {
    value
        .and_then(|v| v.parse::<u64>().ok())
        .filter(|page| *page >= 1)
        .unwrap_or(1)
}

/// The fields every POST form of a page carries.
fn hidden_fields(
    from: &str,
    page: Option<u64>,
    occurrence_id: Option<&str>,
    search: &Search,
) -> Vec<(String, String)> {
    let mut hidden = vec![("from".to_owned(), from.to_owned())];
    if let Some(page) = page {
        hidden.push(("page".to_owned(), page.to_string()));
    }
    if let Some(occurrence) = occurrence_id {
        hidden.push(("occurrence_id".to_owned(), occurrence.to_owned()));
    }
    hidden.extend(
        search_pairs(search)
            .into_iter()
            .map(|(k, v)| (k.to_owned(), v)),
    );
    hidden
}

// ---- the list ----

/// The search form's values.
struct SearchForm {
    reason: String,
    source_line: String,
    source_function: String,
    status: String,
}

struct Row {
    id: i64,
    /// `-<id>`, which ends the ids of the row's forms.
    suffix: String,
    href: String,
    kind: String,
    reason: String,
    has_source: bool,
    source_function: String,
    source_line: String,
    last: When,
    total: u64,
    resolved: bool,
    muted: bool,
}

#[derive(Template)]
#[template(path = "errors.html")]
struct ListPage {
    shell: Shell,
    statuses: Vec<Tab>,
    search: SearchForm,
    rows: Vec<Row>,
    hidden: Vec<(String, String)>,
    prev_href: Option<String>,
    next_href: Option<String>,
}

/// `GET /errors` (`Dashboard`).
pub async fn index(State(state): State<AppState>, RawQuery(query): RawQuery) -> Response {
    let params = pairs(query.as_deref().unwrap_or_default().as_bytes());
    let search = search_from(&params);
    let page = page_of(param(&params, "page").as_deref());
    let listed = match crashes::list(&state.db, &search, page).await {
        Ok(listed) => listed,
        Err(error) => return crash_response(&error),
    };
    let counts = match crashes::status_counts(&state.db).await {
        Ok(counts) => counts,
        Err(error) => return crash_response(&error),
    };
    let now = state.clock.now();
    let base = search_pairs(&search);
    let rows = listed
        .errors
        .iter()
        .map(|(error, total)| Row {
            id: error.id,
            suffix: format!("-{}", error.id),
            href: with_query(&format!("/errors/{}", error.id), &base),
            kind: sanitize_module(&error.kind),
            reason: error.reason.clone(),
            has_source: has_source_info(&error.source_function, &error.source_line),
            source_function: sanitize_module(&error.source_function),
            source_line: error.source_line.clone(),
            last: When::new(now, error.last_occurrence_at.get()),
            total: *total,
            resolved: error.status == "resolved",
            muted: error.muted,
        })
        .collect();
    let page_href = |page: u64| {
        let mut query = base.clone();
        if page > 1 {
            query.push(("page", page.to_string()));
        }
        with_query("/errors", &query)
    };
    let text = |value: &Option<String>| value.clone().unwrap_or_default();
    render(
        StatusCode::OK,
        &ListPage {
            shell: Shell::load(
                &state,
                Section::Errors,
                "Errors",
                "Crash reports from Mydia servers and players.",
            )
            .await,
            statuses: status_tabs(&search, counts),
            hidden: hidden_fields("list", Some(page), None, &search),
            prev_href: (page > 1).then(|| page_href(page - 1)),
            next_href: (page < listed.total_pages).then(|| page_href(page + 1)),
            search: SearchForm {
                reason: text(&search.reason),
                source_line: text(&search.source_line),
                source_function: text(&search.source_function),
                status: text(&search.status),
            },
            rows,
        },
    )
}

/// The status tabs, which keep the rest of the search. Their counts are of
/// every error, so a search hides them.
fn status_tabs(search: &Search, counts: crashes::StatusCounts) -> Vec<Tab> {
    let searching = Search {
        status: None,
        ..search.clone()
    } != Search::default();
    [
        ("all", "All", None, counts.unresolved + counts.resolved),
        (
            "unresolved",
            "Unresolved",
            Some("unresolved"),
            counts.unresolved,
        ),
        ("resolved", "Resolved", Some("resolved"), counts.resolved),
    ]
    .into_iter()
    .map(|(id, label, status, count)| Tab {
        id: format!("errors-status-{id}"),
        label,
        href: with_query(
            "/errors",
            &search_pairs(&Search {
                status: status.map(str::to_owned),
                ..search.clone()
            }),
        ),
        current: search.status.as_deref() == status,
        count: (!searching).then_some(count),
    })
    .collect()
}

/// `ErrorTracker.Error.has_source_info?/1`.
fn has_source_info(source_function: &str, source_line: &str) -> bool {
    !(source_function == "-" && source_line == "-")
}

// ---- one error ----

struct ErrorView {
    id: i64,
    kind: String,
    has_source: bool,
    source_function: String,
    source_line: String,
    last_seen: String,
    first_seen: String,
    resolved: bool,
    muted: bool,
}

struct FrameView {
    app: String,
    call: String,
    location: String,
}

struct OccurrenceView {
    reason: String,
    context: String,
    /// Newest first, with the position `length - index` the page numbers it by.
    breadcrumbs: Vec<(usize, String)>,
    lines: Vec<FrameView>,
}

struct OptionView {
    id: i64,
    at: String,
    selected: bool,
}

#[derive(Template)]
#[template(path = "error.html")]
struct ShowPage {
    shell: Shell,
    error: ErrorView,
    occurrence: OccurrenceView,
    total_occurrences: u64,
    occurrences: Vec<OptionView>,
    occurrence_base: String,
    occurrence_query: String,
    prev_href: Option<String>,
    next_href: Option<String>,
    hidden: Vec<(String, String)>,
}

/// A JSON scalar as Elixir's string interpolation writes it.
fn scalar(value: &Value) -> String {
    match value {
        Value::String(text) => text.clone(),
        Value::Null => String::new(),
        other => other.to_string(),
    }
}

/// The stacktrace lines (`occurrence.stacktrace.lines`).
fn frames(stacktrace: &str) -> Vec<FrameView> {
    let value: Value = serde_json::from_str(stacktrace).unwrap_or(Value::Null);
    let Some(lines) = value.get("lines").and_then(Value::as_array) else {
        return Vec::new();
    };
    lines
        .iter()
        .map(|line| {
            let field = |name: &str| line.get(name).cloned().unwrap_or(Value::Null);
            let app = match field("application") {
                Value::String(app) => app,
                _ => OTP_APP.to_owned(),
            };
            let call = format!(
                "{}.{}/{}",
                sanitize_module(&scalar(&field("module"))),
                scalar(&field("function")),
                scalar(&field("arity")),
            );
            let location = match field("line") {
                Value::Null | Value::Bool(false) => "(nofile)".to_owned(),
                number => format!("{}:{}", scalar(&field("file")), scalar(&number)),
            };
            FrameView {
                app,
                call,
                location,
            }
        })
        .collect()
}

fn breadcrumbs(stored: &str) -> Vec<(usize, String)> {
    let value: Value = serde_json::from_str(stored).unwrap_or(Value::Null);
    let items = value.as_array().cloned().unwrap_or_default();
    let len = items.len();
    items
        .iter()
        .rev()
        .enumerate()
        .map(|(index, item)| (len - index, scalar(item)))
        .collect()
}

macro_rules! literal_occurrence {
    ($name:ident, $segment:literal) => {
        /// `GET /errors/:id/<action>`: the action's path is also an
        /// occurrence id (a 400, as for any id that is no integer).
        async fn $name(
            State(state): State<AppState>,
            Path(id): Path<String>,
            RawQuery(query): RawQuery,
        ) -> Response {
            show_with(&state, &id, Some($segment), query.as_deref()).await
        }
    };
}
literal_occurrence!(get_resolve, "resolve");
literal_occurrence!(get_unresolve, "unresolve");
literal_occurrence!(get_mute, "mute");
literal_occurrence!(get_unmute, "unmute");

/// `GET /errors/:id`.
pub async fn show(
    State(state): State<AppState>,
    Path(id): Path<String>,
    RawQuery(query): RawQuery,
) -> Response {
    show_with(&state, &id, None, query.as_deref()).await
}

/// `GET /errors/:id/:occurrence_id`.
pub async fn show_occurrence(
    State(state): State<AppState>,
    Path((id, occurrence_id)): Path<(String, String)>,
    RawQuery(query): RawQuery,
) -> Response {
    show_with(&state, &id, Some(&occurrence_id), query.as_deref()).await
}

async fn show_with(
    state: &AppState,
    id: &str,
    occurrence_id: Option<&str>,
    query: Option<&str>,
) -> Response {
    let params = pairs(query.unwrap_or_default().as_bytes());
    let search = search_from(&params);
    let error_id = match parse_id(id) {
        Ok(id) => id,
        Err(response) => return response,
    };
    let occurrence_key = match occurrence_id.map(parse_id).transpose() {
        Ok(key) => key,
        Err(response) => {
            // `Repo.get!(Error, id)` runs first: an unknown error is a 404.
            return match crashes::get(&state.db, error_id).await {
                Ok(_) => response,
                Err(error) => crash_response(&error),
            };
        }
    };
    let loaded = async {
        let error = crashes::get(&state.db, error_id).await?;
        let occurrence = crashes::occurrence(&state.db, error_id, occurrence_key).await?;
        let related = match &occurrence {
            Some(occurrence) => Some(crashes::related(&state.db, occurrence).await?),
            None => None,
        };
        Ok::<_, CrashError>((error, occurrence, related))
    }
    .await;
    let (error, occurrence, related) = match loaded {
        Ok(loaded) => loaded,
        Err(error) => return crash_response(&error),
    };
    let (Some(occurrence), Some(related)) = (occurrence, related) else {
        // The template reads the occurrence's fields: an error without one
        // raises.
        tracing::error!(error_id, "error has no occurrence to show");
        return error_page(StatusCode::INTERNAL_SERVER_ERROR, true);
    };
    let shell = Shell::load(
        state,
        Section::Errors,
        // `String.replace("\n", " ") |> String.trim()`.
        error.reason.replace('\n', " ").trim(),
        format!(
            "Error #{} · {}",
            error.id,
            format_datetime(occurrence.inserted_at)
        ),
    )
    .await
    .back(with_query("/errors", &search_pairs(&search)), "All errors");
    render(
        StatusCode::OK,
        &show_page(shell, &error, &occurrence, &related, &search, occurrence_id),
    )
}

fn show_page(
    shell: Shell,
    error: &crashes::Error,
    occurrence: &Occurrence,
    related: &crashes::Related,
    search: &Search,
    occurrence_id: Option<&str>,
) -> ShowPage {
    let base = search_pairs(search);
    let occurrence_path = |id: i64| with_query(&format!("/errors/{}/{id}", error.id), &base);
    let query = with_query("", &base);
    ShowPage {
        shell,
        total_occurrences: related.total,
        occurrences: related
            .occurrences
            .iter()
            .map(|o| OptionView {
                id: o.id,
                at: format_datetime(o.inserted_at),
                selected: o.id == occurrence.id,
            })
            .collect(),
        occurrence_base: format!("/errors/{}/", error.id),
        occurrence_query: query,
        prev_href: related.prev.map(|o| occurrence_path(o.id)),
        next_href: related.next.map(|o| occurrence_path(o.id)),
        hidden: hidden_fields("show", None, occurrence_id, search),
        occurrence: OccurrenceView {
            reason: occurrence.reason.clone(),
            context: occurrence.context.clone(),
            breadcrumbs: breadcrumbs(&occurrence.breadcrumbs),
            lines: frames(&occurrence.stacktrace),
        },
        error: ErrorView {
            id: error.id,
            kind: sanitize_module(&error.kind),
            has_source: has_source_info(&error.source_function, &error.source_line),
            source_function: sanitize_module(&error.source_function),
            source_line: error.source_line.clone(),
            last_seen: format_datetime(error.last_occurrence_at),
            first_seen: format_datetime(error.inserted_at),
            resolved: error.status == "resolved",
            muted: error.muted,
        },
    }
}

// ---- the events ----

#[derive(Clone, Copy)]
enum Action {
    Resolve,
    Unresolve,
    Mute,
    Unmute,
}

macro_rules! action {
    ($name:ident, $action:expr) => {
        /// The `LiveView` event of the same name.
        async fn $name(state: State<AppState>, id: Path<String>, body: Bytes) -> Response {
            act(state, id, body, $action).await
        }
    };
}
action!(resolve, Action::Resolve);
action!(unresolve, Action::Unresolve);
action!(mute, Action::Mute);
action!(unmute, Action::Unmute);

async fn act(
    State(state): State<AppState>,
    Path(id): Path<String>,
    body: Bytes,
    action: Action,
) -> Response {
    let error_id = match parse_id(&id) {
        Ok(id) => id,
        Err(response) => return response,
    };
    let now = state.clock.now();
    let db = &state.db;
    let result = match action {
        Action::Resolve => crashes::resolve(db, error_id, now).await,
        Action::Unresolve => crashes::unresolve(db, error_id, now).await,
        Action::Mute => crashes::mute(db, error_id, now).await,
        Action::Unmute => crashes::unmute(db, error_id, now).await,
    };
    match result {
        Ok(_) | Err(CrashError::WrongStatus(_)) => {
            let back = Return::from_form(&pairs(&body));
            Redirect::to(&back.location(error_id)).into_response()
        }
        Err(error) => crash_response(&error),
    }
}

/// The `/errors` routes (`error_tracker_dashboard("/errors")` and the POST
/// actions that replace its events).
pub fn pages() -> axum::Router<AppState> {
    axum::Router::new()
        .route("/errors", get(index))
        .route("/errors/{id}", get(show))
        .route("/errors/{id}/resolve", get(get_resolve).post(resolve))
        .route("/errors/{id}/unresolve", get(get_unresolve).post(unresolve))
        .route("/errors/{id}/mute", get(get_mute).post(mute))
        .route("/errors/{id}/unmute", get(get_unmute).post(unmute))
        .route("/errors/{id}/{occurrence_id}", get(show_occurrence))
}

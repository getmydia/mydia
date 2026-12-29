//! The feedback inbox (`MetadataRelayWeb.FeedbackLive.Index`).
//!
//! The `LiveView` events become HTTP (spec section 7): `filter` is the
//! `state` and `type` query parameters of `GET /feedback`, `toggle_expand` a
//! `<details>`, and `mark_read`, `archive` and `save_github_ref` are
//! `POST /feedback/:id/{read,archive,github-ref}`. Each POST answers 303 to
//! `/feedback` with the filters it was sent from (hidden fields) and, when
//! it failed, `notice=missing` or `notice=failed`, which `GET /feedback`
//! shows as the flash `put_flash` set.

use askama::Template;
use axum::body::Bytes;
use axum::extract::{Path, RawQuery, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse as _, Redirect, Response};
use chrono::{DateTime, Utc};

use super::{Section, Shell, Tab, When, error_page, render};
use crate::AppState;
use crate::feedback::{self, FeedbackError, State as SubmissionState, Submission};

const MESSAGE_PREVIEW_LIMIT: usize = 220;
/// The filters with their tabs' labels.
const STATE_FILTERS: [(&str, &str); 4] = [
    ("unread", "Unread"),
    ("read", "Read"),
    ("archived", "Archived"),
    ("all", "All"),
];
const TYPE_FILTERS: [(&str, &str); 4] = [
    ("all", "All types"),
    ("bug", "Bugs"),
    ("idea", "Ideas"),
    ("question", "Questions"),
];

/// The state and type filters in force (`@state_filter`, `@type_filter`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Filters {
    pub state: String,
    pub r#type: String,
}

impl Filters {
    /// `mount` (no parameter: `unread`, `all`) and `normalize_*_filter`
    /// (a value that is not a filter: `all`).
    pub fn from_params(state: Option<&str>, r#type: Option<&str>) -> Filters {
        Filters {
            state: match state {
                None => "unread".to_owned(),
                Some(v) if STATE_FILTERS.iter().any(|(id, _)| *id == v) => v.to_owned(),
                Some(_) => "all".to_owned(),
            },
            r#type: match r#type {
                Some(v) if TYPE_FILTERS.iter().any(|(id, _)| *id == v) => v.to_owned(),
                _ => "all".to_owned(),
            },
        }
    }

    fn location(&self, notice: Option<&str>) -> String {
        let mut query = url::form_urlencoded::Serializer::new(String::new());
        query
            .append_pair("state", &self.state)
            .append_pair("type", &self.r#type);
        if let Some(notice) = notice {
            query.append_pair("notice", notice);
        }
        format!("/feedback?{}", query.finish())
    }
}

/// The last value of `name` in a urlencoded string, as Plug decodes it.
pub(super) fn param(pairs: &[(String, String)], name: &str) -> Option<String> {
    pairs
        .iter()
        .rev()
        .find(|(k, _)| k == name)
        .map(|(_, v)| v.clone())
}

pub(super) fn pairs(input: &[u8]) -> Vec<(String, String)> {
    url::form_urlencoded::parse(input)
        .map(|(k, v)| (k.into_owned(), v.into_owned()))
        .collect()
}

/// One submission, as the template shows it.
pub struct Row {
    pub id: String,
    pub type_label: &'static str,
    pub type_tone: &'static str,
    pub state: String,
    pub state_label: &'static str,
    pub github_ref: Option<String>,
    pub github_ref_value: String,
    pub preview: String,
    pub message: String,
    pub expandable: bool,
    pub contact: String,
    pub instance: String,
    pub version: String,
    pub source_ip: String,
    pub received: When,
}

impl Row {
    fn new(s: &Submission, now: DateTime<Utc>) -> Row {
        let expandable = s.message.len() > MESSAGE_PREVIEW_LIMIT;
        Row {
            id: s.id.clone(),
            type_label: type_label(&s.r#type),
            type_tone: type_tone(&s.r#type),
            state: s.state.clone(),
            state_label: state_label(&s.state),
            github_ref: s.github_ref.clone(),
            github_ref_value: s.github_ref.clone().unwrap_or_default(),
            preview: if expandable {
                // `String.slice(message, 0, 220) <> "..."` counts graphemes;
                // characters are the same for the text people send.
                let head: String = s.message.chars().take(MESSAGE_PREVIEW_LIMIT).collect();
                format!("{head}...")
            } else {
                s.message.clone()
            },
            message: s.message.clone(),
            expandable,
            contact: s
                .contact
                .clone()
                .unwrap_or_else(|| "None provided".to_owned()),
            instance: s
                .instance_id
                .as_deref()
                .map_or_else(|| "anonymous".to_owned(), |id| id.chars().take(8).collect()),
            version: s
                .mydia_version
                .clone()
                .unwrap_or_else(|| "Unknown".to_owned()),
            source_ip: s.source_ip.clone().unwrap_or_else(|| "Unknown".to_owned()),
            received: When::new(now, s.inserted_at.get()),
        }
    }
}

pub(super) fn type_label(t: &str) -> &'static str {
    match t {
        "bug" => "Bug",
        "idea" => "Idea",
        _ => "Question",
    }
}

fn state_label(s: &str) -> &'static str {
    match s {
        "unread" => "Unread",
        "read" => "Read",
        _ => "Archived",
    }
}

pub(super) fn type_tone(t: &str) -> &'static str {
    match t {
        "bug" => "status-error",
        "idea" => "status-info",
        _ => "status-warning",
    }
}

/// What an empty list says about its filters.
fn empty_copy(filters: &Filters) -> String {
    let state = match filters.state.as_str() {
        "all" => "",
        state => &format!("{state} "),
    };
    match filters.r#type.as_str() {
        "all" => format!("There is no {state}feedback."),
        kind => format!("There is no {state}feedback of type {kind}."),
    }
}

#[derive(Template)]
#[template(path = "feedback.html")]
struct FeedbackPage {
    shell: Shell,
    filters: Filters,
    states: Vec<Tab>,
    types: Vec<Tab>,
    empty_copy: String,
    submissions: Vec<Row>,
}

/// The flash a `notice` parameter stands for.
fn flash_for(notice: Option<&str>) -> Option<String> {
    match notice {
        Some("missing") => Some("Feedback no longer exists.".to_owned()),
        Some("failed") => Some("Could not update feedback.".to_owned()),
        _ => None,
    }
}

/// The state tabs, with every submission's count per state while no type is
/// chosen (the counts are of all types).
fn state_tabs(filters: &Filters, summary: &feedback::Summary) -> Vec<Tab> {
    STATE_FILTERS
        .into_iter()
        .map(|(state, label)| Tab {
            id: format!("feedback-state-{state}"),
            label,
            href: Filters {
                state: state.to_owned(),
                r#type: filters.r#type.clone(),
            }
            .location(None),
            current: filters.state == state,
            count: (filters.r#type == "all").then_some(match state {
                "unread" => summary.unread,
                "read" => summary.read,
                "archived" => summary.archived,
                _ => summary.total,
            }),
        })
        .collect()
}

fn type_tabs(filters: &Filters) -> Vec<Tab> {
    TYPE_FILTERS
        .into_iter()
        .map(|(kind, label)| Tab {
            id: format!("feedback-type-{kind}"),
            label,
            href: Filters {
                state: filters.state.clone(),
                r#type: kind.to_owned(),
            }
            .location(None),
            current: filters.r#type == kind,
            count: None,
        })
        .collect()
}

/// `GET /feedback`.
pub async fn index(State(state): State<AppState>, RawQuery(query): RawQuery) -> Response {
    let params = pairs(query.as_deref().unwrap_or_default().as_bytes());
    let filters = Filters::from_params(
        param(&params, "state").as_deref(),
        param(&params, "type").as_deref(),
    );
    let notice = param(&params, "notice");
    let listed = async {
        let state_filter = SubmissionState::parse(&filters.state);
        let type_filter = (filters.r#type != "all").then_some(filters.r#type.as_str());
        let submissions = feedback::list_submissions(&state.db, state_filter, type_filter).await?;
        let summary = feedback::submission_summary(&state.db).await?;
        Ok::<_, FeedbackError>((submissions, summary))
    }
    .await;
    let (submissions, summary) = match listed {
        Ok(listed) => listed,
        Err(error) => {
            tracing::error!(%error, "feedback dashboard failed");
            return error_page(StatusCode::INTERNAL_SERVER_ERROR, true);
        }
    };
    let now = state.clock.now();
    let page = FeedbackPage {
        shell: Shell::load(
            &state,
            Section::Feedback,
            "Feedback",
            "Sent from Mydia servers.",
        )
        .await
        .error(flash_for(notice.as_deref())),
        states: state_tabs(&filters, &summary),
        types: type_tabs(&filters),
        empty_copy: empty_copy(&filters),
        submissions: submissions.iter().map(|s| Row::new(s, now)).collect(),
        filters,
    };
    render(StatusCode::OK, &page)
}

/// `mark_read`.
pub async fn mark_read(state: State<AppState>, id: Path<String>, body: Bytes) -> Response {
    update(state, id, body, |s, id| async move {
        feedback::set_state(&s.db, s.clock.now(), &id, SubmissionState::Read).await
    })
    .await
}

/// `archive`.
pub async fn archive(state: State<AppState>, id: Path<String>, body: Bytes) -> Response {
    update(state, id, body, |s, id| async move {
        feedback::set_state(&s.db, s.clock.now(), &id, SubmissionState::Archived).await
    })
    .await
}

/// `save_github_ref`: a missing field is `""`, which clears the tag.
pub async fn save_github_ref(state: State<AppState>, id: Path<String>, body: Bytes) -> Response {
    let github_ref = param(&pairs(&body), "github_ref").unwrap_or_default();
    update(state, id, body, move |s, id| async move {
        feedback::set_github_ref(&s.db, s.clock.now(), &id, Some(&github_ref)).await
    })
    .await
}

/// `update_submission/3`: the change, then back to the list.
async fn update<F, Fut>(
    State(state): State<AppState>,
    Path(id): Path<String>,
    body: Bytes,
    change: F,
) -> Response
where
    F: FnOnce(AppState, String) -> Fut,
    Fut: Future<Output = Result<Submission, FeedbackError>>,
{
    let form = pairs(&body);
    let filters = Filters::from_params(
        param(&form, "state").as_deref(),
        param(&form, "type").as_deref(),
    );
    let notice = match change(state, id).await {
        Ok(_) => None,
        Err(FeedbackError::NotFound) => Some("missing"),
        Err(FeedbackError::Invalid(_)) => Some("failed"),
        Err(FeedbackError::Db(error)) => {
            tracing::error!(%error, "feedback update failed");
            return error_page(StatusCode::INTERNAL_SERVER_ERROR, true);
        }
    };
    Redirect::to(&filters.location(notice)).into_response()
}

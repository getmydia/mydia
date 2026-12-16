//! `MetadataRelayWeb.FeedbackLive.Index`: the feedback triage page.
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

use super::{Flash, error_page, render};
use crate::AppState;
use crate::feedback::{self, FeedbackError, State as SubmissionState, Submission};

const MESSAGE_PREVIEW_LIMIT: usize = 220;
const VALID_STATE_FILTERS: [&str; 4] = ["unread", "read", "archived", "all"];
const VALID_TYPE_FILTERS: [&str; 4] = ["bug", "idea", "question", "all"];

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
                Some(v) if VALID_STATE_FILTERS.contains(&v) => v.to_owned(),
                Some(_) => "all".to_owned(),
            },
            r#type: match r#type {
                Some(v) if VALID_TYPE_FILTERS.contains(&v) => v.to_owned(),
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

pub struct Stats {
    pub total: u64,
    pub unread: u64,
    pub read: u64,
    pub archived: u64,
}

/// One submission, as the template shows it.
pub struct Row {
    pub id: String,
    pub type_label: &'static str,
    pub type_badge: &'static str,
    pub state: String,
    pub state_label: &'static str,
    pub state_badge: &'static str,
    pub github_ref: Option<String>,
    pub github_ref_value: String,
    pub preview: String,
    pub message: String,
    pub expandable: bool,
    pub contact: String,
    pub instance: String,
    pub version: String,
    pub source_ip: String,
    pub received: String,
}

impl Row {
    fn new(s: &Submission) -> Row {
        let expandable = s.message.len() > MESSAGE_PREVIEW_LIMIT;
        Row {
            id: s.id.clone(),
            type_label: type_label(&s.r#type),
            type_badge: type_badge_class(&s.r#type),
            state: s.state.clone(),
            state_label: state_label(&s.state),
            state_badge: state_badge_class(&s.state),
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
            received: s
                .inserted_at
                .get()
                .format("%Y-%m-%d %H:%M:%S UTC")
                .to_string(),
        }
    }
}

fn type_label(t: &str) -> &'static str {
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

fn type_badge_class(t: &str) -> &'static str {
    match t {
        "bug" => "badge-error",
        "idea" => "badge-info",
        _ => "badge-warning",
    }
}

fn state_badge_class(s: &str) -> &'static str {
    match s {
        "unread" => "badge-primary",
        "read" => "badge-ghost",
        _ => "badge-neutral",
    }
}

fn label_for_state_filter(filter: &str) -> &'static str {
    match filter {
        "unread" => "unread",
        "read" => "read",
        "archived" => "archived",
        _ => "all states",
    }
}

fn label_for_type_filter(filter: &str) -> &'static str {
    match filter {
        "bug" => "bug",
        "idea" => "idea",
        "question" => "question",
        _ => "all types",
    }
}

#[derive(Template)]
#[template(path = "feedback.html")]
struct FeedbackPage {
    page_title: Option<String>,
    flash: Flash,
    summary: Stats,
    filters: Filters,
    filter_summary: String,
    empty_copy: String,
    submissions: Vec<Row>,
}

/// The flash a `notice` parameter stands for.
fn flash_for(notice: Option<&str>) -> Flash {
    Flash {
        error: match notice {
            Some("missing") => Some("Feedback no longer exists.".to_owned()),
            Some("failed") => Some("Could not update feedback.".to_owned()),
            _ => None,
        },
        info: None,
    }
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
    let page = FeedbackPage {
        page_title: Some("Feedback Dashboard".to_owned()),
        flash: flash_for(notice.as_deref()),
        summary: Stats {
            total: summary.total,
            unread: summary.unread,
            read: summary.read,
            archived: summary.archived,
        },
        filter_summary: format!(
            "Showing {} matching submissions - State: {} - Type: {}",
            submissions.len(),
            label_for_state_filter(&filters.state),
            label_for_type_filter(&filters.r#type)
        ),
        empty_copy: format!(
            "No {} {} submissions match the current filters.",
            label_for_state_filter(&filters.state),
            label_for_type_filter(&filters.r#type)
        ),
        submissions: submissions.iter().map(Row::new).collect(),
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

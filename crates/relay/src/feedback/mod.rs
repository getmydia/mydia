//! `MetadataRelay.Feedback`: in-app feedback sent from Mydia instances, and
//! its triage (`POST /feedback` in [`handler`], the maintainer mail in
//! [`notifier`], the dashboard in Task 23).

pub mod handler;
pub mod notifier;

use axum::Router;
use axum::routing::post;
use chrono::{DateTime, Utc};
use mydia_core::error::{Classify, ErrorKind};
use mydia_db::Db;
use mydia_db::types::UtcSeconds;
use sea_orm::ActiveModelTrait as _;
use sea_orm::{
    ActiveValue::Set, ColumnTrait as _, EntityTrait as _, QueryFilter as _, QueryOrder as _,
};

use crate::AppState;
use crate::db::entities::feedback_submissions as submissions;

pub use submissions::Model as Submission;

/// `Submission` `@types`.
pub const TYPES: [&str; 3] = ["bug", "idea", "question"];

/// `POST /feedback`.
pub fn routes() -> Router<AppState> {
    Router::new().route("/feedback", post(handler::post_feedback))
}

/// A submission's triage state (`@states`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum State {
    Unread,
    Read,
    Archived,
}

impl State {
    pub fn as_str(self) -> &'static str {
        match self {
            State::Unread => "unread",
            State::Read => "read",
            State::Archived => "archived",
        }
    }

    pub fn parse(value: &str) -> Option<State> {
        match value {
            "unread" => Some(State::Unread),
            "read" => Some(State::Read),
            "archived" => Some(State::Archived),
            _ => None,
        }
    }
}

/// The attributes of `create_submission/1`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct NewSubmission {
    pub r#type: String,
    pub message: String,
    pub contact: Option<String>,
    pub instance_id: Option<String>,
    pub mydia_version: Option<String>,
    pub source_ip: Option<String>,
}

/// Why a feedback operation failed.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum FeedbackError {
    /// The changeset's errors, as `"<field> <message>"`.
    #[error("invalid feedback: {}", .0.join(", "))]
    Invalid(Vec<String>),
    #[error("feedback not found")]
    NotFound,
    #[error("database error: {0}")]
    Db(String),
}

impl Classify for FeedbackError {
    fn kind(&self) -> ErrorKind {
        match self {
            FeedbackError::Invalid(_) => ErrorKind::Invalid,
            FeedbackError::NotFound => ErrorKind::NotFound,
            FeedbackError::Db(_) => ErrorKind::Internal,
        }
    }
}

fn db_error(error: impl std::fmt::Display) -> FeedbackError {
    FeedbackError::Db(error.to_string())
}

/// Ecto `cast`: a blank string is `nil`.
fn cast(value: Option<&str>) -> Option<String> {
    value.filter(|v| !v.trim().is_empty()).map(str::to_owned)
}

/// `Feedback.create_submission/1`: `Submission.changeset/2` (type and
/// message required, type one of [`TYPES`]) and the insert, in state
/// `unread`.
pub async fn create_submission(
    db: &Db,
    now: DateTime<Utc>,
    attrs: &NewSubmission,
) -> Result<Submission, FeedbackError> {
    // `traverse_errors` returns a map: fields in key order.
    let mut errors = Vec::new();
    if cast(Some(&attrs.message)).is_none() {
        errors.push("message can't be blank".to_owned());
    }
    let r#type = match cast(Some(&attrs.r#type)) {
        None => {
            errors.push("type can't be blank".to_owned());
            String::new()
        }
        Some(t) if !TYPES.contains(&t.as_str()) => {
            errors.push("type is invalid".to_owned());
            t
        }
        Some(t) => t,
    };
    if !errors.is_empty() {
        return Err(FeedbackError::Invalid(errors));
    }
    let at = UtcSeconds::new(now);
    let row = submissions::ActiveModel {
        id: Set(uuid::Uuid::new_v4().hyphenated().to_string()),
        r#type: Set(r#type),
        message: Set(attrs.message.clone()),
        contact: Set(cast(attrs.contact.as_deref())),
        instance_id: Set(cast(attrs.instance_id.as_deref())),
        mydia_version: Set(cast(attrs.mydia_version.as_deref())),
        source_ip: Set(cast(attrs.source_ip.as_deref())),
        state: Set(State::Unread.as_str().to_owned()),
        github_ref: Set(None),
        inserted_at: Set(at),
        updated_at: Set(at),
    };
    row.insert(db.conn()).await.map_err(db_error)
}

/// `Feedback.list_submissions/1`: newest first, optionally of one state and
/// one type (`None` is the dashboard's `all`).
pub async fn list_submissions(
    db: &Db,
    state: Option<State>,
    r#type: Option<&str>,
) -> Result<Vec<Submission>, FeedbackError> {
    let mut query = submissions::Entity::find();
    if let Some(state) = state {
        query = query.filter(submissions::Column::State.eq(state.as_str()));
    }
    if let Some(t) = r#type {
        query = query.filter(submissions::Column::Type.eq(t));
    }
    query
        .order_by_desc(submissions::Column::InsertedAt)
        .all(db.conn())
        .await
        .map_err(db_error)
}

/// `Feedback.get_submission/1`: `None` for an id that is not a UUID.
pub async fn get_submission(db: &Db, id: &str) -> Result<Option<Submission>, FeedbackError> {
    let Some(id) = cast_uuid(id) else {
        return Ok(None);
    };
    submissions::Entity::find()
        .filter(submissions::Column::Id.eq(id))
        .one(db.conn())
        .await
        .map_err(db_error)
}

/// `Ecto.UUID.cast/1` of a string: the canonical 36-character form, in
/// lower case.
fn cast_uuid(id: &str) -> Option<String> {
    if id.len() != 36 {
        return None;
    }
    uuid::Uuid::parse_str(id)
        .ok()
        .map(|u| u.hyphenated().to_string())
}

/// `Feedback.update_state/2` for the submission `id`. Like `Repo.update/1`, a
/// change that changes nothing writes nothing.
pub async fn set_state(
    db: &Db,
    now: DateTime<Utc>,
    id: &str,
    state: State,
) -> Result<Submission, FeedbackError> {
    update(db, now, id, |row| {
        (row.state != state.as_str()).then(|| submissions::ActiveModel {
            state: Set(state.as_str().to_owned()),
            ..Default::default()
        })
    })
    .await
}

/// `Feedback.set_github_ref/2` for the submission `id`; a blank value clears
/// the tag, as Ecto casts it to `nil`.
pub async fn set_github_ref(
    db: &Db,
    now: DateTime<Utc>,
    id: &str,
    github_ref: Option<&str>,
) -> Result<Submission, FeedbackError> {
    let github_ref = cast(github_ref);
    update(db, now, id, |row| {
        (row.github_ref != github_ref).then(|| submissions::ActiveModel {
            github_ref: Set(github_ref.clone()),
            ..Default::default()
        })
    })
    .await
}

async fn update(
    db: &Db,
    now: DateTime<Utc>,
    id: &str,
    changes: impl FnOnce(&Submission) -> Option<submissions::ActiveModel>,
) -> Result<Submission, FeedbackError> {
    let row = get_submission(db, id)
        .await?
        .ok_or(FeedbackError::NotFound)?;
    let Some(mut change) = changes(&row) else {
        return Ok(row);
    };
    change.id = Set(row.id.clone());
    change.updated_at = Set(UtcSeconds::new(now));
    change.update(db.conn()).await.map_err(db_error)
}

//! `GET /`: the dashboard's home, each area's key number and latest entries.

use askama::Template;
use axum::extract::State;
use axum::http::StatusCode;
use axum::response::Response;

use super::feedback::{type_label, type_tone};
use super::installs::{self, Bars, Chart, Installs};
use super::logs::{self, ReportRow};
use super::{Section, Shell, When, error_page, render};
use crate::AppState;
use crate::crashes::{self, Search, Status};
use crate::feedback::{self, State as SubmissionState};
use crate::player_logs::PlayerLogs;
use crate::update_check::{self, Field};

/// Entries listed per area.
const LATEST: usize = 5;

struct Stat {
    /// Also its icon's name in `ui.html`.
    id: &'static str,
    href: &'static str,
    label: &'static str,
    value: u64,
    note: String,
}

struct InstallsView {
    chart: Chart,
    week: String,
    versions: Bars,
}

struct FeedbackRow {
    id: String,
    message: String,
    label: &'static str,
    tone: &'static str,
    received: When,
}

struct ErrorRow {
    id: i64,
    kind: String,
    reason: String,
    total: u64,
    last: When,
}

#[derive(Template)]
#[template(path = "overview.html")]
struct OverviewPage {
    shell: Shell,
    stats: Vec<Stat>,
    installs: Option<InstallsView>,
    feedback: Vec<FeedbackRow>,
    errors: Vec<ErrorRow>,
    reports: Vec<ReportRow>,
}

/// `GET /`.
pub async fn index(State(state): State<AppState>) -> Response {
    match build(&state).await {
        Ok(page) => render(StatusCode::OK, &page),
        Err(error) => {
            tracing::error!(%error, "dashboard overview failed");
            error_page(StatusCode::INTERNAL_SERVER_ERROR, true)
        }
    }
}

type LoadError = Box<dyn std::error::Error + Send + Sync>;

async fn build(state: &AppState) -> Result<OverviewPage, LoadError> {
    let now = state.clock.now();
    let installs = installs::load(state).await?;
    let summary = feedback::submission_summary(&state.db).await?;
    let unread = feedback::list_submissions(&state.db, Some(SubmissionState::Unread), None).await?;
    let error_counts = crashes::status_counts(&state.db).await?;
    let unresolved = Search {
        status: Some(Status::Unresolved.as_str().to_owned()),
        ..Search::default()
    };
    let errors = crashes::list(&state.db, &unresolved, 1).await?.errors;
    let player_logs = PlayerLogs::from_state(state);
    let devices = player_logs.list_devices().await?;
    let streaming = logs::streaming_devices(&player_logs, now).await?.len();
    let reports = player_logs.list_recent_reports(LATEST as u64).await?;

    let numbers = vec![
        installs_stat(installs.as_ref()),
        Stat {
            id: "feedback",
            href: "/feedback",
            label: "Unread feedback",
            value: summary.unread,
            note: format!("{} in total", summary.total),
        },
        Stat {
            id: "errors",
            href: "/errors?status=unresolved",
            label: "Unresolved errors",
            value: error_counts.unresolved,
            note: format!("{} resolved", error_counts.resolved),
        },
        Stat {
            id: "logs",
            href: "/logs",
            label: "Devices streaming logs",
            value: streaming as u64,
            note: format!("in the last hour, of {}", devices.len()),
        },
    ];
    let installs = match installs {
        Some(installs) => {
            let versions =
                update_check::breakdown(&state.db, installs.week, Field::Version).await?;
            Some(InstallsView {
                chart: installs.chart,
                week: installs.week.to_string(),
                versions: installs::bars(versions, LATEST),
            })
        }
        None => None,
    };
    Ok(OverviewPage {
        shell: Shell::load(
            state,
            Section::Overview,
            "Overview",
            "What Mydia servers and players sent to the relay.",
        )
        .await,
        stats: numbers,
        installs,
        feedback: unread
            .into_iter()
            .take(LATEST)
            .map(|s| FeedbackRow {
                label: type_label(&s.r#type),
                tone: type_tone(&s.r#type),
                received: When::new(now, s.inserted_at.get()),
                id: s.id,
                message: s.message,
            })
            .collect(),
        errors: errors
            .into_iter()
            .take(LATEST)
            .map(|(error, total)| ErrorRow {
                id: error.id,
                kind: super::errors::sanitize_module(&error.kind),
                reason: error.reason,
                total,
                last: When::new(now, error.last_occurrence_at.get()),
            })
            .collect(),
        reports: logs::report_rows(&reports, &devices, now),
    })
}

/// The last full week, since the one in progress is always short of it; that
/// one stands in until there is a full week.
fn installs_stat(installs: Option<&Installs>) -> Stat {
    let (value, note) = match installs {
        None => (0, "no install yet".to_owned()),
        Some(i) if i.last == 0 => (i.so_far, "this week so far".to_owned()),
        Some(i) if i.before == 0 => (i.last, "last week".to_owned()),
        Some(i) => {
            let change = i.last.abs_diff(i.before);
            let sign = if i.last < i.before { "−" } else { "+" };
            (
                i.last,
                format!("last week, {sign}{change} on the one before"),
            )
        }
    };
    Stat {
        id: "installs",
        href: "/installs",
        label: "Active installs",
        value,
        note,
    }
}

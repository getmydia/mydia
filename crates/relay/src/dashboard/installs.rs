//! `MetadataRelayWeb.InstallsLive.Index`: distinct installs per week and the
//! latest week's split by version, architecture and database.

use askama::Template;
use axum::extract::State;
use axum::http::StatusCode;
use axum::response::Response;

use super::{Flash, error_page, render};
use crate::AppState;
use crate::update_check::{self, Field, RecordError};

pub struct Week {
    pub date: String,
    pub installs: u64,
    pub current: bool,
}

pub struct Breakdown {
    pub title: &'static str,
    pub id: String,
    pub rows: Vec<(String, u64)>,
}

#[derive(Template)]
#[template(path = "installs.html")]
struct InstallsPage {
    page_title: Option<String>,
    flash: Flash,
    weeks: Vec<Week>,
    latest: String,
    breakdowns: Vec<Breakdown>,
}

/// `GET /installs`.
pub async fn index(State(state): State<AppState>) -> Response {
    match build(&state).await {
        Ok(page) => render(StatusCode::OK, &page),
        Err(error) => {
            tracing::error!(%error, "installs dashboard failed");
            error_page(StatusCode::INTERNAL_SERVER_ERROR, true)
        }
    }
}

async fn build(state: &AppState) -> Result<InstallsPage, RecordError> {
    let counts = update_check::weekly_counts(&state.db, 12).await?;
    let current = update_check::week_of(state.clock.now().date_naive());
    let latest = counts.first().map(|(week, _)| *week);
    let mut breakdowns = Vec::new();
    if let Some(week) = latest {
        for (title, field) in [
            ("Version", Field::Version),
            ("Architecture", Field::Arch),
            ("Database", Field::Db),
        ] {
            breakdowns.push(Breakdown {
                title,
                id: title.to_lowercase(),
                rows: update_check::breakdown(&state.db, week, field).await?,
            });
        }
    }
    Ok(InstallsPage {
        page_title: Some("Installs".to_owned()),
        flash: Flash::default(),
        weeks: counts
            .iter()
            .map(|(week, installs)| Week {
                date: week.format("%Y-%m-%d").to_string(),
                installs: *installs,
                current: *week == current,
            })
            .collect(),
        latest: latest.map_or_else(String::new, |w| w.format("%Y-%m-%d").to_string()),
        breakdowns,
    })
}

//! `GET /installs`: distinct installs per week and one week's split by version,
//! architecture and database.

use askama::Template;
use axum::extract::State;
use axum::http::StatusCode;
use axum::response::Response;
use chrono::{Duration, NaiveDate};

use super::{Section, Shell, error_page, render};
use crate::AppState;
use crate::update_check::{self, Field, RecordError};

/// The weeks shown, the one in progress included.
const WEEKS: u8 = 12;

pub struct Week {
    pub date: String,
    pub installs: u64,
    pub current: bool,
}

/// A gridline and its label, `at` percent up the chart.
pub struct Tick {
    pub value: u64,
    pub at: u64,
}

pub struct Column {
    pub date: String,
    /// The week's day as the axis writes it (`Sep 21`).
    pub label: String,
    pub installs: u64,
    pub current: bool,
    /// Percent of the chart.
    pub height: String,
}

/// The installs of the last [`WEEKS`] weeks, oldest first.
pub struct Chart {
    pub ticks: Vec<Tick>,
    pub columns: Vec<Column>,
}

pub struct Bar {
    pub label: String,
    pub count: u64,
    /// Percent of the largest bar.
    pub width: String,
    /// Percent of every install.
    pub share: String,
    /// The bar that sums the values left out.
    pub rest: bool,
}

pub struct Bars {
    pub rows: Vec<Bar>,
    pub total: u64,
}

/// The installs of the last weeks.
pub struct Installs {
    pub chart: Chart,
    /// The week the breakdowns are of: the last full one, or the latest with
    /// any install when that one had none.
    pub week: NaiveDate,
    /// Installs in the last full week, the one before it and the week in
    /// progress.
    pub last: u64,
    pub before: u64,
    pub so_far: u64,
    /// The weeks that saw any install, newest first.
    pub weeks: Vec<Week>,
}

/// `None` before any install has checked for updates.
pub async fn load(state: &AppState) -> Result<Option<Installs>, RecordError> {
    let counts = update_check::weekly_counts(&state.db, u64::from(WEEKS)).await?;
    let Some((latest, _)) = counts.first().copied() else {
        return Ok(None);
    };
    let current = update_check::week_of(state.clock.now().date_naive());
    let of = |week: NaiveDate| {
        counts
            .iter()
            .find(|(w, _)| *w == week)
            .map_or(0, |(_, installs)| *installs)
    };
    let last_week = current - Duration::weeks(1);
    let last = of(last_week);
    let recent: Vec<(NaiveDate, u64)> = (0..WEEKS)
        .rev()
        .map(|ago| current - Duration::weeks(i64::from(ago)))
        .map(|week| (week, of(week)))
        .collect();
    Ok(Some(Installs {
        chart: chart(&recent, current),
        week: if last > 0 { last_week } else { latest },
        last,
        before: of(current - Duration::weeks(2)),
        so_far: of(current),
        weeks: counts
            .iter()
            .map(|(week, installs)| Week {
                date: week.to_string(),
                installs: *installs,
                current: *week == current,
            })
            .collect(),
    }))
}

/// `part` of `whole` as a percentage with one decimal.
fn percent(part: u64, whole: u64) -> String {
    let tenths = (part * 1_000 + whole / 2).checked_div(whole).unwrap_or(0);
    format!("{}.{}", tenths / 10, tenths % 10)
}

/// The smallest step of 1, 2 or 5 times a power of ten that takes at most four
/// gridlines above zero to reach `max`.
fn step(max: u64) -> u64 {
    let mut unit = 1;
    loop {
        for step in [unit, unit * 2, unit * 5] {
            if step * 4 >= max {
                return step;
            }
        }
        unit *= 10;
    }
}

fn chart(weeks: &[(NaiveDate, u64)], current: NaiveDate) -> Chart {
    let max = weeks.iter().map(|(_, n)| *n).max().unwrap_or(0).max(1);
    let step = step(max);
    let lines = max.div_ceil(step);
    let top = step * lines;
    Chart {
        ticks: (0..=lines)
            .map(|i| Tick {
                value: i * step,
                at: i * 100 / lines,
            })
            .collect(),
        columns: weeks
            .iter()
            .map(|(week, installs)| Column {
                date: week.to_string(),
                label: week.format("%b %-d").to_string(),
                installs: *installs,
                current: *week == current,
                height: percent(*installs, top),
            })
            .collect(),
    }
}

/// `rows` (largest first) as bars; past `limit` of them, the last bar sums the
/// others.
pub fn bars(rows: Vec<(String, u64)>, limit: usize) -> Bars {
    let total = rows.iter().map(|(_, n)| n).sum();
    let mut shown: Vec<(String, u64, bool)> = rows
        .into_iter()
        .map(|(label, n)| (label, n, false))
        .collect();
    if shown.len() > limit {
        let others = shown.split_off(limit.saturating_sub(1));
        let sum = others.iter().map(|(_, n, _)| n).sum();
        shown.push((format!("{} others", others.len()), sum, true));
    }
    let largest = shown.iter().map(|(_, n, _)| *n).max().unwrap_or(0);
    Bars {
        rows: shown
            .into_iter()
            .map(|(label, count, rest)| Bar {
                label,
                count,
                width: percent(count, largest),
                share: percent(count, total),
                rest,
            })
            .collect(),
        total,
    }
}

#[derive(Template)]
#[template(path = "installs.html")]
struct InstallsPage {
    shell: Shell,
    installs: Option<Installs>,
    /// Id, title and bars.
    breakdowns: Vec<(&'static str, &'static str, Bars)>,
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
    let installs = load(state).await?;
    let mut breakdowns = Vec::new();
    if let Some(installs) = &installs {
        for (id, title, field) in [
            ("version", "Version", Field::Version),
            ("architecture", "Architecture", Field::Arch),
            ("database", "Database", Field::Db),
        ] {
            let rows = update_check::breakdown(&state.db, installs.week, field).await?;
            breakdowns.push((id, title, bars(rows, usize::MAX)));
        }
    }
    Ok(InstallsPage {
        shell: Shell::load(
            state,
            Section::Installs,
            "Installs",
            "Distinct Mydia servers that checked for updates. A server checks at boot and once a week.",
        )
        .await,
        installs,
        breakdowns,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_axis_takes_round_steps_that_hold_the_largest_week() {
        for (max, expected) in [
            (1, 1),
            (4, 1),
            (5, 2),
            (9, 5),
            (21, 10),
            (180, 50),
            (1_201, 500),
        ] {
            assert_eq!(step(max), expected, "{max}");
        }
        let monday = NaiveDate::from_ymd_opt(2026, 9, 21).unwrap();
        let chart = chart(&[(monday - Duration::weeks(1), 90), (monday, 45)], monday);
        let ticks: Vec<(u64, u64)> = chart.ticks.iter().map(|t| (t.value, t.at)).collect();
        assert_eq!(ticks, [(0, 0), (50, 50), (100, 100)]);
        let columns: Vec<(&str, &str, bool)> = chart
            .columns
            .iter()
            .map(|c| (c.label.as_str(), c.height.as_str(), c.current))
            .collect();
        assert_eq!(
            columns,
            [("Sep 14", "90.0", false), ("Sep 21", "45.0", true)]
        );
    }

    #[test]
    fn bars_past_the_limit_are_summed_in_the_last_one() {
        let rows = [("a", 6), ("b", 3), ("c", 2), ("d", 1)]
            .map(|(label, n)| (label.to_owned(), n))
            .to_vec();
        let shown = bars(rows.clone(), 3);
        assert_eq!(shown.total, 12);
        let labels: Vec<(&str, u64, &str, bool)> = shown
            .rows
            .iter()
            .map(|b| (b.label.as_str(), b.count, b.width.as_str(), b.rest))
            .collect();
        assert_eq!(
            labels,
            [
                ("a", 6, "100.0", false),
                ("b", 3, "50.0", false),
                ("2 others", 3, "50.0", true)
            ]
        );
        assert_eq!(shown.rows[0].share, "50.0");
        assert_eq!(bars(rows, 4).rows.len(), 4);
    }
}

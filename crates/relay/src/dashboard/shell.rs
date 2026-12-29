//! What every dashboard page shares: the [`Shell`] around it (`layout.html`)
//! and the small values the pieces of `ui.html` show.

use chrono::{DateTime, Utc};

use super::assets;
use crate::AppState;
use crate::{crashes, feedback};

/// The pages of the navigation, in its order.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Section {
    Overview,
    Installs,
    Feedback,
    Errors,
    Logs,
}

pub struct NavItem {
    /// Also its icon's name in `ui.html`.
    pub id: &'static str,
    pub href: &'static str,
    pub label: &'static str,
    pub current: bool,
    /// What waits for a maintainer there; 0 shows nothing.
    pub count: u64,
    /// What `count` counts.
    pub counts: &'static str,
}

/// The navigation, header and flash around a page.
pub struct Shell {
    pub title: String,
    pub subtitle: String,
    /// The page this one belongs to: its link and label.
    pub back: Option<(String, &'static str)>,
    pub error: Option<String>,
    pub nav: Vec<NavItem>,
    pub css_href: String,
}

impl Shell {
    /// The shell of a page of `section`. The navigation's counts are extra: a
    /// page whose own data loads is shown without them when they do not.
    pub async fn load(
        state: &AppState,
        section: Section,
        title: impl Into<String>,
        subtitle: impl Into<String>,
    ) -> Shell {
        let unread = match feedback::submission_summary(&state.db).await {
            Ok(summary) => summary.unread,
            Err(error) => {
                tracing::error!(%error, "the navigation could not count unread feedback");
                0
            }
        };
        let unresolved = match crashes::status_counts(&state.db).await {
            Ok(counts) => counts.unresolved,
            Err(error) => {
                tracing::error!(%error, "the navigation could not count unresolved errors");
                0
            }
        };
        let item = |of, id, href, label, count, counts| NavItem {
            id,
            href,
            label,
            current: of == section,
            count,
            counts,
        };
        Shell {
            title: title.into(),
            subtitle: subtitle.into(),
            back: None,
            error: None,
            nav: vec![
                item(Section::Overview, "overview", "/", "Overview", 0, ""),
                item(
                    Section::Installs,
                    "installs",
                    "/installs",
                    "Installs",
                    0,
                    "",
                ),
                item(
                    Section::Feedback,
                    "feedback",
                    "/feedback",
                    "Feedback",
                    unread,
                    "unread",
                ),
                item(
                    Section::Errors,
                    "errors",
                    "/errors",
                    "Errors",
                    unresolved,
                    "unresolved",
                ),
                item(Section::Logs, "logs", "/logs", "Logs", 0, ""),
            ],
            css_href: assets::app_css_href(),
        }
    }

    #[must_use]
    pub fn back(mut self, href: impl Into<String>, label: &'static str) -> Shell {
        self.back = Some((href.into(), label));
        self
    }

    #[must_use]
    pub fn error(mut self, error: Option<String>) -> Shell {
        self.error = error;
        self
    }
}

/// A link of a row of tabs.
pub struct Tab {
    pub id: String,
    pub label: &'static str,
    pub href: String,
    pub current: bool,
    pub count: Option<u64>,
}

/// A time as lists show it: how long ago, and exactly.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct When {
    pub ago: String,
    pub exact: String,
    pub iso: String,
}

impl When {
    pub fn new(now: DateTime<Utc>, at: DateTime<Utc>) -> When {
        let minutes = (now - at).num_minutes();
        let ago = match minutes {
            ..1 => "just now".to_owned(),
            1..60 => format!("{minutes} min ago"),
            60..1_440 => format!("{} h ago", minutes / 60),
            1_440..43_200 => format!("{} d ago", minutes / 1_440),
            _ => at.format("%Y-%m-%d").to_string(),
        };
        When {
            ago,
            exact: at.format("%Y-%m-%d %H:%M:%S UTC").to_string(),
            iso: at.format("%Y-%m-%dT%H:%M:%SZ").to_string(),
        }
    }
}

#[cfg(test)]
mod tests {
    use chrono::{Duration, TimeZone as _};

    use super::*;

    #[test]
    fn a_time_reads_as_how_long_ago_until_it_is_a_month_old() {
        let now = Utc.with_ymd_and_hms(2026, 3, 31, 12, 0, 0).unwrap();
        for (ago, expected) in [
            // A clock ahead of ours.
            (Duration::minutes(-5), "just now"),
            (Duration::seconds(59), "just now"),
            (Duration::seconds(60), "1 min ago"),
            (Duration::minutes(59), "59 min ago"),
            (Duration::minutes(60), "1 h ago"),
            (Duration::hours(23), "23 h ago"),
            (Duration::hours(24), "1 d ago"),
            (Duration::days(29), "29 d ago"),
            (Duration::days(30), "2026-03-01"),
        ] {
            assert_eq!(When::new(now, now - ago).ago, expected);
        }
        assert_eq!(When::new(now, now).exact, "2026-03-31 12:00:00 UTC");
        assert_eq!(When::new(now, now).iso, "2026-03-31T12:00:00Z");
    }
}

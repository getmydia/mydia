//! `Mydia.Media.MinimumAvailability`: when automatic search may look for a
//! movie, from the global `media.minimum_availability` setting or a movie's
//! own override.

use std::collections::HashMap;

use chrono::{Days, NaiveDate};
use mydia_db::types::DbUuid;
use sea_orm::{ColumnTrait as _, EntityTrait as _, QueryFilter as _};
use uuid::Uuid;

use crate::detail::Meta;
use crate::entities::media_items;
use crate::{Library, LibraryError};

/// `MinimumAvailability`'s theatrical fallback (and ceiling) in days.
const THEATRICAL_FALLBACK_DAYS: u64 = 90;
/// TMDB statuses that mean "not released yet".
const UNRELEASED_STATUSES: &[&str] = &["Rumored", "Planned", "In Production", "Post Production"];
/// Bounded `IN` lists, under both backends' bind-parameter ceilings.
const ID_CHUNK: usize = 500;

/// `MinimumAvailability.Status`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AvailabilityStatus {
    /// The level that applied (the movie's override, else `global`).
    pub level: String,
    /// The date it becomes eligible, or `None` when it need not wait.
    pub eligible_on: Option<NaiveDate>,
    /// Whether automatic search may look for the movie today.
    pub available: bool,
}

fn status_from(
    override_level: Option<&str>,
    metadata_present: bool,
    meta: &Meta,
    global: &str,
    today: NaiveDate,
) -> AvailabilityStatus {
    let level = override_level.unwrap_or(global).to_owned();
    let eligible_on = if !metadata_present || level == "announced" {
        None
    } else {
        match level.as_str() {
            "in_cinemas" => meta.date("release_date"),
            "released" => {
                let theatrical = meta
                    .date("release_date")
                    .and_then(|date| date.checked_add_days(Days::new(THEATRICAL_FALLBACK_DAYS)));
                [
                    meta.date("digital_release_date"),
                    meta.date("physical_release_date"),
                    theatrical,
                ]
                .into_iter()
                .flatten()
                .min()
            }
            _ => None,
        }
    };
    let available = match eligible_on {
        Some(date) => date <= today,
        None => {
            level == "announced"
                || !meta
                    .str("status")
                    .is_some_and(|status| UNRELEASED_STATUSES.contains(&status.as_str()))
        }
    };
    AvailabilityStatus {
        level,
        eligible_on,
        available,
    }
}

impl Library {
    /// `MinimumAvailability.status/3` for the stored movie `id`: `None` when
    /// the item does not exist.
    pub async fn availability_status(
        &self,
        id: Uuid,
        global: &str,
        today: NaiveDate,
    ) -> Result<Option<AvailabilityStatus>, LibraryError> {
        Ok(self
            .availability_statuses(&[id], global, today)
            .await?
            .remove(&id))
    }

    /// Statuses for the stored media items in `ids`; unknown ids are absent.
    pub async fn availability_statuses(
        &self,
        ids: &[Uuid],
        global: &str,
        today: NaiveDate,
    ) -> Result<HashMap<Uuid, AvailabilityStatus>, LibraryError> {
        let mut out = HashMap::new();
        for chunk in ids.chunks(ID_CHUNK) {
            let keys: Vec<DbUuid> = chunk.iter().copied().map(DbUuid).collect();
            let rows = media_items::Entity::find()
                .filter(media_items::Column::Id.is_in(keys))
                .all(self.db.conn())
                .await?;
            for item in rows {
                let meta = Meta::parse(item.metadata.as_deref());
                out.insert(
                    item.id.0,
                    status_from(
                        item.minimum_availability.as_deref(),
                        item.metadata.is_some(),
                        &meta,
                        global,
                        today,
                    ),
                );
            }
        }
        Ok(out)
    }
}

/// `MinimumAvailability.status/3` for an already-loaded movie row.
pub fn status_for(item: &media_items::Model, global: &str, today: NaiveDate) -> AvailabilityStatus {
    let meta = Meta::parse(item.metadata.as_deref());
    status_from(
        item.minimum_availability.as_deref(),
        item.metadata.is_some(),
        &meta,
        global,
        today,
    )
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, reason = "tests may unwrap")]
    use chrono::NaiveDate;

    use super::*;

    fn d(s: &str) -> NaiveDate {
        NaiveDate::parse_from_str(s, "%Y-%m-%d").unwrap()
    }

    fn avail(metadata: &str, override_level: Option<&str>) -> AvailabilityStatus {
        status_from(
            override_level,
            true,
            &Meta::parse(Some(metadata)),
            "released",
            d("2031-01-01"),
        )
    }

    #[test]
    fn announced_never_waits() {
        let status = avail(
            r#"{"release_date":"2031-03-01","digital_release_date":"2031-05-12"}"#,
            Some("announced"),
        );
        assert_eq!(status.level, "announced");
        assert_eq!(status.eligible_on, None);
        assert!(status.available);
    }

    #[test]
    fn in_cinemas_waits_for_the_theatrical_date() {
        let status = avail(r#"{"release_date":"2031-03-01"}"#, Some("in_cinemas"));
        assert_eq!(status.eligible_on, Some(d("2031-03-01")));
        assert!(!status.available);
        let missing = avail("{}", Some("in_cinemas"));
        assert_eq!(missing.eligible_on, None);
        assert!(missing.available);
    }

    #[test]
    fn released_takes_the_earlier_of_digital_and_physical() {
        let digital = avail(
            r#"{"digital_release_date":"2031-05-12","physical_release_date":"2031-07-01"}"#,
            None,
        );
        assert_eq!(digital.level, "released");
        assert_eq!(digital.eligible_on, Some(d("2031-05-12")));
        let physical = avail(
            r#"{"digital_release_date":"2031-08-01","physical_release_date":"2031-07-01"}"#,
            None,
        );
        assert_eq!(physical.eligible_on, Some(d("2031-07-01")));
    }

    #[test]
    fn released_falls_back_to_theatrical_plus_ninety_and_caps_late_reissues() {
        let fallback = avail(r#"{"release_date":"2031-03-01"}"#, None);
        assert_eq!(fallback.eligible_on, Some(d("2031-05-30")));
        let reissue = avail(
            r#"{"release_date":"1984-06-01","physical_release_date":"2027-03-01"}"#,
            None,
        );
        assert_eq!(reissue.eligible_on, Some(d("1984-08-30")));
    }

    #[test]
    fn released_with_no_dates_or_no_metadata_does_not_wait() {
        let none = avail("{}", None);
        assert_eq!(none.eligible_on, None);
        assert!(none.available);
        let no_metadata = status_from(None, false, &Meta::parse(None), "released", d("2031-01-01"));
        assert_eq!(no_metadata.eligible_on, None);
        assert!(no_metadata.available);
    }

    #[test]
    fn unreleased_status_waits_until_announced_and_released_does_not() {
        let post = avail(r#"{"status":"Post Production"}"#, None);
        assert_eq!(post.eligible_on, None);
        assert!(!post.available);
        let announced = status_from(
            Some("announced"),
            true,
            &Meta::parse(Some(r#"{"status":"Post Production"}"#)),
            "released",
            d("2031-01-01"),
        );
        assert!(announced.available);
        let released = avail(r#"{"status":"Released"}"#, None);
        assert!(released.available);
    }

    #[test]
    fn unavailable_the_day_before_eligible_and_available_on_it() {
        let before = status_from(
            Some("in_cinemas"),
            true,
            &Meta::parse(Some(r#"{"release_date":"2031-03-01"}"#)),
            "released",
            d("2031-02-28"),
        );
        assert!(!before.available);
        let on = status_from(
            Some("in_cinemas"),
            true,
            &Meta::parse(Some(r#"{"release_date":"2031-03-01"}"#)),
            "released",
            d("2031-03-01"),
        );
        assert!(on.available);
    }

    #[test]
    fn the_movie_override_beats_the_global_level() {
        let status = avail(r#"{"release_date":"2031-03-01"}"#, Some("in_cinemas"));
        assert_eq!(status.level, "in_cinemas");
    }
}

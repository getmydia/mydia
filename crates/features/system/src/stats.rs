//! Playback reporting for the admin dashboard (`Playback.Stats`), from the
//! `playback.started` rows of `events`: only a real streaming session
//! writes one, so media-server syncs never show as plays.
//!
//! Differences from Elixir: days are UTC dates (Elixir buckets by the
//! host's UTC offset), and `recent_plays` returns the play's references
//! (user, movie or episode id) instead of resolved titles, because titles
//! belong to `library`; the SPA resolves them, and a play whose content was
//! deleted is not dropped here.

use std::collections::{BTreeMap, HashSet};

use chrono::{DateTime, Duration, NaiveDate, Utc};
use mydia_db::types::UtcSeconds;
use sea_orm::{
    ColumnTrait as _, EntityTrait as _, QueryFilter as _, QueryOrder as _, QuerySelect as _,
};
use serde::Serialize;
use utoipa::ToSchema;
use uuid::Uuid;

use crate::entities::events;
use crate::{System, SystemError};

/// Event type of a play.
const PLAYBACK_STARTED: &str = "playback.started";
/// Rows read per requested recent play: filtering and de-duplication shrink
/// the scan (`@scan_factor`), bounded by `SCAN_CEILING`.
const SCAN_FACTOR: u64 = 5;
const SCAN_CEILING: u64 = 200;
/// Recent plays listed (`recent_plays(15)` on the dashboard).
pub const RECENT_PLAYS: u64 = 15;
/// Longest window served.
pub const MAX_DAYS: u32 = 365;

/// Plays on one UTC day.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, ToSchema)]
pub struct DayPlays {
    /// `YYYY-MM-DD`.
    #[schema(value_type = String, format = Date)]
    pub date: NaiveDate,
    /// `movies` plus `episodes`.
    pub count: u32,
    pub movies: u32,
    pub episodes: u32,
}

/// One play.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, ToSchema)]
pub struct RecentPlay {
    /// The viewer's id as recorded (not necessarily a user id).
    pub user_id: Option<String>,
    /// `media_item` (a movie) or `episode`.
    pub resource_type: String,
    pub resource_id: Uuid,
    /// When playback started.
    pub played_at: DateTime<Utc>,
}

/// The dashboard's playback figures.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, ToSchema)]
pub struct PlaybackStats {
    /// One entry per day of the window, oldest first, zero days included.
    pub plays_per_day: Vec<DayPlays>,
    /// Newest first, one per (viewer, title).
    pub recent_plays: Vec<RecentPlay>,
}

impl System {
    /// Plays per UTC day over the last `days` days (today included), and the
    /// most recent plays.
    pub async fn playback_stats(&self, days: u32) -> Result<PlaybackStats, SystemError> {
        let days = days.clamp(1, MAX_DAYS);
        let now = self.clock.now();
        let today = now.date_naive();
        let first = today - Duration::days(i64::from(days) - 1);
        Ok(PlaybackStats {
            plays_per_day: self.plays_per_day(first, today).await?,
            recent_plays: self.recent_plays(RECENT_PLAYS).await?,
        })
    }

    async fn plays_per_day(
        &self,
        first: NaiveDate,
        today: NaiveDate,
    ) -> Result<Vec<DayPlays>, SystemError> {
        let since = first.and_time(chrono::NaiveTime::MIN).and_utc();
        let rows: Vec<(UtcSeconds, Option<String>)> = events::Entity::find()
            .select_only()
            .column(events::Column::InsertedAt)
            .column(events::Column::ResourceType)
            .filter(events::Column::Type.eq(PLAYBACK_STARTED))
            .filter(events::Column::InsertedAt.gte(UtcSeconds::new(since)))
            .into_tuple()
            .all(self.db.conn())
            .await?;
        let mut counts: BTreeMap<NaiveDate, (u32, u32)> = BTreeMap::new();
        let mut day = first;
        while day <= today {
            counts.insert(day, (0, 0));
            day += Duration::days(1);
        }
        for (at, resource_type) in rows {
            let date = at.get().date_naive();
            if let Some(entry) = counts.get_mut(&date) {
                match resource_type.as_deref() {
                    Some("media_item") => entry.0 += 1,
                    Some("episode") => entry.1 += 1,
                    _ => {}
                }
            }
        }
        Ok(counts
            .into_iter()
            .map(|(date, (movies, episodes))| DayPlays {
                date,
                count: movies + episodes,
                movies,
                episodes,
            })
            .collect())
    }

    /// `recent_plays/1` without the content lookup: newest first
    /// (`inserted_at desc, id desc`), de-duplicated by viewer and title.
    pub async fn recent_plays(&self, limit: u64) -> Result<Vec<RecentPlay>, SystemError> {
        let scan = (limit.saturating_mul(SCAN_FACTOR)).min(SCAN_CEILING);
        let rows = events::Entity::find()
            .filter(events::Column::Type.eq(PLAYBACK_STARTED))
            .order_by_desc(events::Column::InsertedAt)
            .order_by_desc(events::Column::Id)
            .limit(scan)
            .all(self.db.conn())
            .await?;
        let mut seen = HashSet::new();
        let mut out = Vec::new();
        for row in rows {
            let (Some(resource_type), Some(resource_id)) = (row.resource_type, row.resource_id)
            else {
                continue;
            };
            if !matches!(resource_type.as_str(), "media_item" | "episode") {
                continue;
            }
            if !seen.insert((row.actor_id.clone(), resource_type.clone(), resource_id.0)) {
                continue;
            }
            out.push(RecentPlay {
                user_id: row.actor_id,
                resource_type,
                resource_id: resource_id.0,
                played_at: row.inserted_at.get(),
            });
            if out.len() as u64 >= limit {
                break;
            }
        }
        Ok(out)
    }
}

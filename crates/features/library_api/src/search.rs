//! Automatic search queueing (`Mydia.Search.queue_auto_searches/2`,
//! `Mydia.Media.Calendar.Search.queue/1`/`queue_all/1`, and the media detail
//! page's `auto_search_download`/`auto_search_season`/`auto_search_episode`
//! events). Shared by the Library GraphQL `searchMediaItem`/`searchSeason`/
//! `searchEpisode` mutations and the cookie-authenticated REST search routes.
//!
//! Jobs are inserted one at a time through `Jobs::insert` so the workers'
//! `unique: [period: 60, fields: [:args]]` deduplication is honoured (as
//! Elixir's singular `Oban.insert/1`; a bulk insert skips uniqueness). Every
//! caller is a search a person asked for, so all of them pass
//! `bypass_delay: true`; a movie whose search a user started also passes
//! `ignore_availability: true` (before its minimum availability, as Elixir's
//! `auto_search_job/2` and `Calendar.Search` do).

use mydia_http::AppState;
use mydia_indexers::jobs::{MOVIE_SEARCH, TV_SHOW_SEARCH};
use mydia_jobs::{Inserted, JobsError};
use mydia_library::auto_search::AutoSearchItem;
use mydia_library::calendar::EntryType;
use serde_json::{Value, json};
use uuid::Uuid;

use crate::add::jobs;

/// `Search.queue_auto_searches/2` for one media item: a movie queues
/// `MovieSearch` in `specific` mode, a show `TVShowSearch` in `show` mode,
/// both with `bypass_delay`. `ignore_availability` is only added for movies,
/// as Elixir's `auto_search_job/2` does.
pub(crate) async fn queue_media_search(
    state: &AppState,
    media_item_id: Uuid,
    is_show: bool,
    ignore_availability: bool,
) -> Result<Inserted, JobsError> {
    let id = media_item_id.to_string();
    let job = if is_show {
        TV_SHOW_SEARCH.new_job(json!({
            "mode": "show",
            "media_item_id": id,
            "bypass_delay": true,
        }))
    } else {
        let mut args = json!({
            "mode": "specific",
            "media_item_id": id,
            "bypass_delay": true,
        });
        if ignore_availability {
            args["ignore_availability"] = Value::Bool(true);
        }
        MOVIE_SEARCH.new_job(args)
    };
    jobs(state).insert(job).await
}

/// `searchSeason`: `TVShowSearch` in `season` mode.
pub(crate) async fn queue_season_search(
    state: &AppState,
    media_item_id: Uuid,
    season: i32,
) -> Result<Inserted, JobsError> {
    let job = TV_SHOW_SEARCH.new_job(json!({
        "mode": "season",
        "media_item_id": media_item_id.to_string(),
        "season_number": season,
        "bypass_delay": true,
    }));
    jobs(state).insert(job).await
}

/// `searchEpisode`: `TVShowSearch` in `specific` mode for one episode.
pub(crate) async fn queue_episode_search(
    state: &AppState,
    episode_id: Uuid,
) -> Result<Inserted, JobsError> {
    let job = TV_SHOW_SEARCH.new_job(json!({
        "mode": "specific",
        "episode_id": episode_id.to_string(),
        "bypass_delay": true,
    }));
    jobs(state).insert(job).await
}

/// `Calendar.Search.queue/1`: an episode searches itself in `specific` mode;
/// a movie searches itself in `specific` mode, ignoring minimum availability.
pub(crate) async fn queue_calendar_search(
    state: &AppState,
    kind: EntryType,
    id: Uuid,
) -> Result<Inserted, JobsError> {
    let job = match kind {
        EntryType::Episode => TV_SHOW_SEARCH.new_job(json!({
            "mode": "specific",
            "episode_id": id.to_string(),
            "bypass_delay": true,
        })),
        EntryType::Movie => MOVIE_SEARCH.new_job(json!({
            "mode": "specific",
            "media_item_id": id.to_string(),
            "bypass_delay": true,
            "ignore_availability": true,
        })),
    };
    jobs(state).insert(job).await
}

/// One candidate whose search job was inserted or deduplicated.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct QueuedSearch {
    pub id: Uuid,
    /// `movie` or `tv_show`.
    pub kind: String,
    pub job_id: i64,
    /// `true` when a matching job already existed and no new row was inserted.
    pub conflict: bool,
}

/// `Search.queue_auto_searches/2`'s outcome: how many jobs were newly
/// inserted (conflicts are not counted, as Elixir's `insert_jobs/2`), how many
/// were already queued, and the per-item results.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct AutoSearchQueued {
    pub queued: u64,
    pub already_queued: u64,
    pub items: Vec<QueuedSearch>,
}

/// `Search.queue_auto_searches/2`: insert one job per candidate, skipping
/// unsupported types, and return the jobs inserted, the existing ones a
/// repeat merged into, and each item's job. Any insertion failure stops the
/// batch with that error (earlier inserts stay, as Elixir's `insert_jobs`).
pub(crate) async fn queue_auto_searches(
    state: &AppState,
    candidates: &[AutoSearchItem],
    ignore_availability: bool,
) -> Result<AutoSearchQueued, JobsError> {
    let jobs = jobs(state);
    let mut out = AutoSearchQueued::default();
    for item in candidates {
        let job = match item.kind.as_str() {
            "movie" => {
                let mut args = json!({
                    "mode": "specific",
                    "media_item_id": item.id.to_string(),
                    "bypass_delay": true,
                });
                if ignore_availability {
                    args["ignore_availability"] = Value::Bool(true);
                }
                MOVIE_SEARCH.new_job(args)
            }
            "tv_show" => TV_SHOW_SEARCH.new_job(json!({
                "mode": "show",
                "media_item_id": item.id.to_string(),
                "bypass_delay": true,
            })),
            other => {
                tracing::warn!(
                    media_item_id = %item.id,
                    kind = other,
                    "Skipping auto search for unsupported media type"
                );
                continue;
            }
        };
        let inserted = jobs.insert(job).await?;
        if inserted.conflict {
            out.already_queued += 1;
        } else {
            out.queued += 1;
        }
        out.items.push(QueuedSearch {
            id: item.id,
            kind: item.kind.clone(),
            job_id: inserted.job.id,
            conflict: inserted.conflict,
        });
    }
    Ok(out)
}

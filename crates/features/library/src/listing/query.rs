//! The listing's SQL: the item filter (Elixir `Media.media_items_query/2`
//! with `Restrictions.apply/2`) and the per-item aggregates, each scoped to
//! the filtered ids through a subquery as Elixir does, so no id list is
//! bound. Portable sea-query only; date logic runs in memory.

use std::collections::{HashMap, HashSet};

use chrono::{DateTime, NaiveDate, Utc};
use mydia_core::auth::Principal;
use mydia_db::types::{DbDate, DbUuid, UtcSeconds};
use mydia_db::{Backend, Db};
use sea_orm::sea_query::{Alias, Expr, SelectStatement};
use sea_orm::{
    ColumnTrait as _, Condition, EntityTrait as _, JoinType, PaginatorTrait as _, QueryFilter as _,
    QueryOrder as _, QuerySelect as _, QueryTrait as _, RelationDef,
};
use uuid::Uuid;

use super::status::EpisodeCounts;
use super::{ListingQuery, MediaKind};
use crate::LibraryError;
use crate::entities::{episodes, media_file_episodes, media_files, media_items};
use crate::filter;
use crate::hooks::SectionClaims;
use crate::scope;

/// A file with its episode's show, its own item, its episode and when it
/// was added.
type SlotRow = (Option<DbUuid>, Option<DbUuid>, Option<DbUuid>, UtcSeconds);

/// An item's slots: the episode (`None` for a movie or an unmatched file)
/// and when its earliest file arrived.
pub(crate) type Slots = Vec<(Option<Uuid>, DateTime<Utc>)>;

/// Bounded `IN` lists, under both backends' bind-parameter ceilings
/// (Elixir `RecentlyAdded`'s `@id_chunk_size`).
const ID_CHUNK: usize = 500;

/// Elixir `MediaFile.versions/0`: not trashed, not an extra.
fn versions() -> Condition {
    Condition::all()
        .add(media_files::Column::TrashedAt.is_null())
        .add(media_files::Column::ExtraKind.is_null())
}

fn link_to_file() -> RelationDef {
    media_file_episodes::Entity::belongs_to(media_files::Entity)
        .from(media_file_episodes::Column::MediaFileId)
        .to(media_files::Column::Id)
        .into()
}

fn link_to_episode() -> RelationDef {
    media_file_episodes::Entity::belongs_to(episodes::Entity)
        .from(media_file_episodes::Column::EpisodeId)
        .to(episodes::Column::Id)
        .into()
}

/// `media_file_episodes` joined to its version file and its episode.
fn episode_file_links() -> sea_orm::Select<media_file_episodes::Entity> {
    media_file_episodes::Entity::find()
        .join(JoinType::InnerJoin, link_to_file())
        .join(JoinType::InnerJoin, link_to_episode())
        .filter(versions())
}

/// The SQL part of the listing filter: section rules or the claims of the
/// viewer's exclusive sections, type, restrictions, monitored and library.
pub(super) fn item_filter(
    backend: Backend,
    p: &Principal,
    q: &ListingQuery,
    claims: &SectionClaims,
) -> Condition {
    let mut cond = claimed(backend, claims);
    if let Some(rules) = &q.section {
        cond = cond.add(filter::condition(backend, rules));
    }
    if let Some(kind) = q.kind {
        cond = cond.add(media_items::Column::Type.eq(kind.as_str()));
    }
    if let Some(r) = scope::condition(p) {
        cond = cond.add(r);
    }
    if let Some(m) = q.monitored {
        cond = cond.add(media_items::Column::Monitored.eq(m));
    }
    if let Some(lib) = q.library_path_id {
        cond = cond.add(library_filter(lib));
    }
    cond
}

/// Elixir `Queries.filter_by_library_path/2`: items with a version file in
/// the library (their own, or an episode's through `media_file_episodes`),
/// plus items with no version file at all whose target library it is.
fn library_filter(lib: Uuid) -> Condition {
    let direct = media_files::Entity::find()
        .select_only()
        .column(media_files::Column::MediaItemId)
        .filter(versions())
        .filter(media_files::Column::LibraryPathId.eq(DbUuid(lib)))
        .filter(media_files::Column::MediaItemId.is_not_null())
        .into_query();
    let via_episode = episode_file_links()
        .select_only()
        .column(episodes::Column::MediaItemId)
        .filter(media_files::Column::LibraryPathId.eq(DbUuid(lib)))
        .into_query();
    // NOT IN over a subquery yielding NULL drops every row: exclude NULLs.
    let has_direct = media_files::Entity::find()
        .select_only()
        .column(media_files::Column::MediaItemId)
        .filter(versions())
        .filter(media_files::Column::MediaItemId.is_not_null())
        .into_query();
    let has_episode = episode_file_links()
        .select_only()
        .column(episodes::Column::MediaItemId)
        .filter(episodes::Column::MediaItemId.is_not_null())
        .into_query();
    Condition::any()
        .add(media_items::Column::Id.in_subquery(direct))
        .add(media_items::Column::Id.in_subquery(via_episode))
        .add(
            Condition::all()
                .add(media_items::Column::LibraryPathId.eq(DbUuid(lib)))
                .add(media_items::Column::Id.not_in_subquery(has_direct))
                .add(media_items::Column::Id.not_in_subquery(has_episode)),
        )
}

pub(super) async fn items(
    db: &Db,
    filter: Condition,
) -> Result<Vec<media_items::Model>, LibraryError> {
    Ok(media_items::Entity::find()
        .filter(filter)
        .all(db.conn())
        .await?)
}

pub(super) fn ids_query(filter: Condition) -> SelectStatement {
    media_items::Entity::find()
        .select_only()
        .column(media_items::Column::Id)
        .filter(filter)
        .into_query()
}

/// Drops what exclusive sections claim (Elixir's `:exclude_categories` and
/// `:exclude_queries`).
pub(crate) fn claimed(backend: Backend, claims: &SectionClaims) -> Condition {
    let mut cond = Condition::all();
    if let Some(c) = filter::exclude_categories(&claims.categories) {
        cond = cond.add(c);
    }
    for predicate in &claims.predicates {
        cond = cond.add(filter::exclude(backend, predicate));
    }
    cond
}

pub(super) async fn count(
    db: &Db,
    p: &Principal,
    kind: MediaKind,
    claims: &SectionClaims,
) -> Result<u64, LibraryError> {
    let select = media_items::Entity::find()
        .filter(claimed(db.backend(), claims))
        .filter(media_items::Column::Type.eq(kind.as_str()));
    Ok(scope::restrict(select, p).count(db.conn()).await?)
}

/// Per item: its own version files, and the resolutions and size of those
/// plus every episode's files.
#[derive(Debug, Clone, Default)]
pub(super) struct FileFacts {
    pub file_count: i64,
    pub resolutions: Vec<String>,
    pub total_size: i64,
}

fn sum_size() -> Expr {
    use sea_orm::sea_query::ExprTrait as _;
    Expr::col((media_files::Entity, media_files::Column::Size))
        .sum()
        .cast_as(Alias::new("BIGINT"))
}

/// Elixir `file_counts/1`: own files grouped by resolution, then episode
/// files summed once per `(episode, file)` link.
pub(super) async fn file_facts(
    db: &Db,
    ids: &SelectStatement,
) -> Result<HashMap<Uuid, FileFacts>, LibraryError> {
    let own: Vec<(DbUuid, Option<String>, i64, Option<i64>)> = media_files::Entity::find()
        .select_only()
        .column(media_files::Column::MediaItemId)
        .column(media_files::Column::Resolution)
        .column_as(media_files::Column::Id.count(), "n")
        .column_as(sum_size(), "total")
        .filter(versions())
        .filter(media_files::Column::MediaItemId.in_subquery(ids.clone()))
        .group_by(media_files::Column::MediaItemId)
        .group_by(media_files::Column::Resolution)
        .order_by_asc(media_files::Column::Resolution)
        .into_tuple()
        .all(db.conn())
        .await?;
    let episode: Vec<(DbUuid, Option<String>, Option<i64>)> = episode_file_links()
        .select_only()
        .column(episodes::Column::MediaItemId)
        .column(media_files::Column::Resolution)
        .column_as(sum_size(), "total")
        .filter(episodes::Column::MediaItemId.in_subquery(ids.clone()))
        .group_by(episodes::Column::MediaItemId)
        .group_by(media_files::Column::Resolution)
        .order_by_asc(media_files::Column::Resolution)
        .into_tuple()
        .all(db.conn())
        .await?;
    let mut out: HashMap<Uuid, FileFacts> = HashMap::new();
    let rows = own.into_iter().chain(
        episode
            .into_iter()
            .map(|(id, res, size)| (id, res, 0, size)),
    );
    for (id, resolution, count, size) in rows {
        let entry = out.entry(id.0).or_default();
        entry.file_count += count;
        entry.total_size += size.unwrap_or(0);
        if let Some(r) = resolution
            && !entry.resolutions.contains(&r)
        {
            entry.resolutions.push(r);
        }
    }
    Ok(out)
}

/// Per show: episode counts over every episode and the monitored ones, the
/// latest air date and the next one after `today`.
#[derive(Debug, Clone, Copy, Default)]
pub(super) struct SeriesFacts {
    pub all: EpisodeCounts,
    pub monitored: EpisodeCounts,
    pub last_air_date: Option<NaiveDate>,
    pub next_air_date: Option<NaiveDate>,
}

/// Elixir `series_counts/1`, aggregated in memory (`today` is the
/// principal's date). `downloading` is the set of episodes with an active
/// download.
pub(super) async fn series_facts(
    db: &Db,
    ids: &SelectStatement,
    today: NaiveDate,
    downloading: &HashSet<Uuid>,
) -> Result<HashMap<Uuid, SeriesFacts>, LibraryError> {
    let eps: Vec<(DbUuid, DbUuid, Option<DbDate>, Option<bool>)> = episodes::Entity::find()
        .select_only()
        .column(episodes::Column::Id)
        .column(episodes::Column::MediaItemId)
        .column(episodes::Column::AirDate)
        .column(episodes::Column::Monitored)
        .filter(episodes::Column::MediaItemId.in_subquery(ids.clone()))
        .into_tuple()
        .all(db.conn())
        .await?;
    let with_files: HashSet<Uuid> = episode_file_links()
        .select_only()
        .column(media_file_episodes::Column::EpisodeId)
        .distinct()
        .filter(episodes::Column::MediaItemId.in_subquery(ids.clone()))
        .into_tuple::<DbUuid>()
        .all(db.conn())
        .await?
        .into_iter()
        .map(|u| u.0)
        .collect();

    let mut out: HashMap<Uuid, SeriesFacts> = HashMap::new();
    for (id, show, air_date, monitored) in eps {
        let air_date = air_date.map(|d| d.0);
        let has_file = with_files.contains(&id.0);
        let expected = air_date.is_some_and(|d| d <= today) || has_file;
        let add = |c: &mut EpisodeCounts| {
            c.total += 1;
            c.expected += i64::from(expected);
            c.downloaded += i64::from(has_file);
            c.downloading += i64::from(downloading.contains(&id.0));
        };
        let facts = out.entry(show.0).or_default();
        add(&mut facts.all);
        if monitored == Some(true) {
            add(&mut facts.monitored);
        }
        if let Some(d) = air_date {
            facts.last_air_date = facts.last_air_date.max(Some(d));
            if d > today {
                facts.next_air_date = Some(facts.next_air_date.map_or(d, |n| n.min(d)));
            }
        }
    }
    Ok(out)
}

/// Elixir `RecentlyAdded.slots_query/1`: per owning item (an episode's
/// show, else the file's own item), its slots, one per episode (`None` for
/// a movie or an unmatched file), each with its earliest file. Trashed
/// files count, so a quality upgrade never moves a slot.
pub(crate) async fn slots(db: &Db, ids: &[Uuid]) -> Result<HashMap<Uuid, Slots>, LibraryError> {
    let file_episode: RelationDef = media_files::Entity::belongs_to(episodes::Entity)
        .from(media_files::Column::EpisodeId)
        .to(episodes::Column::Id)
        .into();
    let mut slots: HashMap<(Uuid, Option<Uuid>), DateTime<Utc>> = HashMap::new();
    for chunk in ids.chunks(ID_CHUNK) {
        let chunk: Vec<DbUuid> = chunk.iter().copied().map(DbUuid).collect();
        // `coalesce(episode's show, file's item) IN chunk`, without coalesce.
        let owner = Condition::any()
            .add(episodes::Column::MediaItemId.is_in(chunk.clone()))
            .add(
                Condition::all()
                    .add(episodes::Column::MediaItemId.is_null())
                    .add(media_files::Column::MediaItemId.is_in(chunk)),
            );
        let rows: Vec<SlotRow> = media_files::Entity::find()
            .select_only()
            .column(episodes::Column::MediaItemId)
            .column(media_files::Column::MediaItemId)
            .column(media_files::Column::EpisodeId)
            .column(media_files::Column::InsertedAt)
            .join(JoinType::LeftJoin, file_episode.clone())
            .filter(owner)
            .into_tuple()
            .all(db.conn())
            .await?;
        for (show, item, episode, inserted_at) in rows {
            let Some(owner) = show.or(item) else { continue };
            let at = inserted_at.get();
            slots
                .entry((owner.0, episode.map(|e| e.0)))
                .and_modify(|first| *first = (*first).min(at))
                .or_insert(at);
        }
    }
    let mut out: HashMap<Uuid, Slots> = HashMap::new();
    for ((owner, episode), first) in slots {
        out.entry(owner).or_default().push((episode, first));
    }
    Ok(out)
}

/// Elixir `RecentlyAdded.added_at_map/1`: per item, the newest of its
/// [`slots`]. Items with no files are absent.
pub(crate) async fn added_at(
    db: &Db,
    ids: &[Uuid],
) -> Result<HashMap<Uuid, DateTime<Utc>>, LibraryError> {
    Ok(slots(db, ids)
        .await?
        .into_iter()
        .filter_map(|(owner, slots)| Some((owner, slots.iter().map(|s| s.1).max()?)))
        .collect())
}

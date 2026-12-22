//! Moves a show's episodes between TVDB's orderings (the writing half of
//! `Mydia.Media.SeasonOrder`; `metadata` fetches the orderings). The
//! orderings regroup the same episodes, so rows are renumbered in place and
//! files, history and monitoring stay with them. Specials never move: the
//! orderings disagree about them.

use std::collections::{HashMap, HashSet};

use mydia_db::types::DbUuid;
use sea_orm::sea_query::Expr;
use sea_orm::{ColumnTrait as _, EntityTrait as _, ExprTrait as _, QueryFilter as _};
use uuid::Uuid;

use crate::entities::{episodes, media_items};
use crate::{ItemUpdated, Library, LibraryError};

/// Season and episode number.
pub type Coordinates = (i32, i32);

const SPECIALS: i32 = 0;
/// No series has this many seasons, so a row parked this far up collides
/// with nothing while the others are renumbered.
const PARKED: i32 = 1000;

/// Why a show was not renumbered; nothing was written.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RemapRefusal {
    /// The ordering lacks this many of the show's episodes.
    Incomplete(usize),
    /// A numbered episode has no provider id to find it by.
    MissingProviderIds,
    /// Two episodes would get the same number.
    Conflicting,
}

impl Library {
    /// Records the ordering a show already uses as chosen, which ends the
    /// suggestion to switch.
    pub async fn confirm_season_order(&self, item: Uuid, order: &str) -> Result<(), LibraryError> {
        media_items::Entity::update_many()
            .col_expr(media_items::Column::SeasonOrder, Expr::value(order))
            .filter(media_items::Column::Id.eq(DbUuid(item)))
            .exec(self.db.conn())
            .await?;
        self.events.publish(ItemUpdated { id: item });
        Ok(())
    }

    /// Whether an episode of the show has no provider id yet (rows older
    /// than that column).
    pub async fn has_untagged_episodes(&self, item: Uuid) -> Result<bool, LibraryError> {
        Ok(episodes::Entity::find()
            .filter(episodes::Column::MediaItemId.eq(DbUuid(item)))
            .filter(episodes::Column::ProviderEpisodeId.is_null())
            .one(self.db.conn())
            .await?
            .is_some())
    }

    /// Gives untagged episodes the provider id found at their number in the
    /// show's present ordering, never one another episode has.
    pub async fn tag_episodes(
        &self,
        item: Uuid,
        ids: HashMap<Coordinates, String>,
    ) -> Result<(), LibraryError> {
        self.db
            .write_txn(move |txn| {
                Box::pin(async move {
                    let rows = episodes::Entity::find()
                        .filter(episodes::Column::MediaItemId.eq(DbUuid(item)))
                        .all(txn)
                        .await?;
                    let mut taken: HashSet<String> = rows
                        .iter()
                        .filter_map(|e| e.provider_episode_id.clone())
                        .collect();
                    for row in rows.iter().filter(|e| e.provider_episode_id.is_none()) {
                        let Some(id) = ids.get(&(row.season_number, row.episode_number)) else {
                            continue;
                        };
                        if taken.insert(id.clone()) {
                            episodes::Entity::update_many()
                                .col_expr(
                                    episodes::Column::ProviderEpisodeId,
                                    Expr::value(id.as_str()),
                                )
                                .filter(episodes::Column::Id.eq(row.id))
                                .exec(txn)
                                .await?;
                        }
                    }
                    Ok(())
                })
            })
            .await?;
        Ok(())
    }

    /// `SeasonOrder.remap/3`: renumbers the show's episodes to `mapping`
    /// (provider id to number, without specials) and records `order`.
    /// `known` holds every id of the ordering, specials too. How many
    /// episodes the mapping covers.
    pub async fn remap_episodes(
        &self,
        item: Uuid,
        order: &'static str,
        mapping: HashMap<String, Coordinates>,
        known: HashSet<String>,
    ) -> Result<Result<usize, RemapRefusal>, LibraryError> {
        let outcome = self
            .db
            .write_txn(move |txn| {
                Box::pin(async move {
                    let rows = episodes::Entity::find()
                        .filter(episodes::Column::MediaItemId.eq(DbUuid(item)))
                        .all(txn)
                        .await?;
                    let plan = match plan(&rows, &mapping, &known) {
                        Ok(plan) => plan,
                        Err(refusal) => return Ok(Err(refusal)),
                    };
                    // Only the rows read above: one inserted meanwhile would
                    // otherwise stay parked.
                    let ids: Vec<DbUuid> = rows.iter().map(|e| e.id).collect();
                    for chunk in ids.chunks(500) {
                        episodes::Entity::update_many()
                            .col_expr(
                                episodes::Column::SeasonNumber,
                                Expr::col(episodes::Column::SeasonNumber).add(PARKED),
                            )
                            .filter(episodes::Column::Id.is_in(chunk.iter().copied()))
                            .exec(txn)
                            .await?;
                    }
                    let mut mapped = 0;
                    for (id, (season, number), moved) in plan {
                        episodes::Entity::update_many()
                            .col_expr(episodes::Column::SeasonNumber, Expr::value(season))
                            .col_expr(episodes::Column::EpisodeNumber, Expr::value(number))
                            .filter(episodes::Column::Id.eq(id))
                            .exec(txn)
                            .await?;
                        mapped += usize::from(moved);
                    }
                    media_items::Entity::update_many()
                        .col_expr(media_items::Column::SeasonOrder, Expr::value(order))
                        .filter(media_items::Column::Id.eq(DbUuid(item)))
                        .exec(txn)
                        .await?;
                    Ok(Ok(mapped))
                })
            })
            .await?;
        if outcome.is_ok() {
            self.events.publish(ItemUpdated { id: item });
        }
        Ok(outcome)
    }
}

/// Each row's new number and whether the mapping gave it.
fn plan(
    rows: &[episodes::Model],
    mapping: &HashMap<String, Coordinates>,
    known: &HashSet<String>,
) -> Result<Vec<(DbUuid, Coordinates, bool)>, RemapRefusal> {
    let numbered = || rows.iter().filter(|e| e.season_number != SPECIALS);
    let missing = numbered()
        .filter_map(|e| e.provider_episode_id.as_ref())
        .filter(|id| !known.contains(*id))
        .count();
    if missing > 0 {
        return Err(RemapRefusal::Incomplete(missing));
    }
    if numbered().any(|e| e.provider_episode_id.is_none()) {
        return Err(RemapRefusal::MissingProviderIds);
    }
    let plan: Vec<_> = rows
        .iter()
        .map(|e| {
            let to = e
                .provider_episode_id
                .as_ref()
                .and_then(|id| mapping.get(id));
            let kept = (e.season_number, e.episode_number);
            (e.id, to.copied().unwrap_or(kept), to.is_some())
        })
        .collect();
    let distinct: HashSet<Coordinates> = plan.iter().map(|(_, to, _)| *to).collect();
    if distinct.len() == plan.len() {
        Ok(plan)
    } else {
        Err(RemapRefusal::Conflicting)
    }
}

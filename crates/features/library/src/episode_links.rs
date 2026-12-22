//! `Mydia.Library.EpisodeLinks`: keeps `media_file_episodes` in step with a
//! media file's episode assignment. A file's `media_file_episodes` rows are
//! what the episode-facing queries (detail, listings, calendar, home) read.

use mydia_db::types::{DbUuid, UtcSeconds};
use sea_orm::{ColumnTrait as _, ConnectionTrait, EntityTrait as _, QueryFilter as _, Set};
use uuid::Uuid;

use crate::entities::media_file_episodes;

/// `EpisodeLinks.add_episode_links/2`: adds links without removing any,
/// doing nothing for pairs that already exist.
pub(crate) async fn add_episode_links(
    conn: &impl ConnectionTrait,
    file_id: DbUuid,
    episode_ids: &[Uuid],
    now: UtcSeconds,
) -> Result<(), sea_orm::DbErr> {
    let mut seen = std::collections::HashSet::new();
    for episode_id in episode_ids {
        if !seen.insert(*episode_id) {
            continue;
        }
        let model = media_file_episodes::ActiveModel {
            id: Set(DbUuid(Uuid::new_v4())),
            media_file_id: Set(file_id),
            episode_id: Set(DbUuid(*episode_id)),
            inserted_at: Set(now),
            updated_at: Set(now),
        };
        media_file_episodes::Entity::insert(model)
            .on_conflict_do_nothing_on([
                media_file_episodes::Column::MediaFileId,
                media_file_episodes::Column::EpisodeId,
            ])
            .exec(conn)
            .await?;
    }
    Ok(())
}

/// `EpisodeLinks.ensure_episode_link/1`: adds the link for a file's primary
/// `episode_id`, purely additive.
pub(crate) async fn ensure_episode_link(
    conn: &impl ConnectionTrait,
    file_id: DbUuid,
    episode_id: DbUuid,
    now: UtcSeconds,
) -> Result<(), sea_orm::DbErr> {
    add_episode_links(conn, file_id, &[episode_id.0], now).await
}

/// `EpisodeLinks.link_file_to_episodes/2`: the authoritative set of episodes
/// a file covers, adding missing links and removing every link outside it.
pub(crate) async fn replace_episode_links(
    conn: &impl ConnectionTrait,
    file_id: DbUuid,
    episode_ids: &[Uuid],
    now: UtcSeconds,
) -> Result<(), sea_orm::DbErr> {
    add_episode_links(conn, file_id, episode_ids, now).await?;
    let mut delete = media_file_episodes::Entity::delete_many()
        .filter(media_file_episodes::Column::MediaFileId.eq(file_id));
    if !episode_ids.is_empty() {
        let keep: Vec<DbUuid> = episode_ids.iter().copied().map(DbUuid).collect();
        delete = delete.filter(media_file_episodes::Column::EpisodeId.is_not_in(keep));
    }
    delete.exec(conn).await?;
    Ok(())
}

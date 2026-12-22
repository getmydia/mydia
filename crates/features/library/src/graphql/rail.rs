//! Helpers for rails other slices build from item rows they chose
//! (favorites, a collection's items, continue watching): the
//! `types`/`category`/`sort` arguments of `DiscoveryResolver.favorites/3`,
//! `RecentlyAddedItem`s stamped with the content's arrival, the browse
//! objects for rows another slice loaded through the library's service,
//! their artwork and their version files.

use async_graphql::{Context, Result};
use mydia_graphql::GqlDateTime;

use super::files::MediaFile;
use super::lists::{Sort, SortInput, sorted_rows};
use super::loaders::{FileOwner, library};
use super::types::{
    Artwork, Episode, ItemRow, MediaCategory, MediaType, Movie, RecentlyAddedItem, TvShow, gql_err,
    media_files,
};
use crate::detail::{Meta, effective_poster};
use crate::entities::{episodes, media_items};
use crate::hooks::ItemKey;
use crate::legacy::image_url_opt;

/// A visible item row as a `Movie` (the caller applied the restrictions).
pub fn movie(model: media_items::Model) -> Movie {
    Movie(ItemRow::new(model))
}

/// A visible item row as a `TvShow`.
pub fn tv_show(model: media_items::Model) -> TvShow {
    TvShow(ItemRow::new(model))
}

/// A visible episode row as an `Episode`.
pub fn episode(model: episodes::Model) -> Episode {
    Episode::new(model)
}

/// `ItemBuilder.artwork/1`: `None` when the item has neither a poster nor
/// metadata.
pub fn item_artwork(model: &media_items::Model) -> Option<Artwork> {
    let row = ItemRow::new(model.clone());
    let poster = effective_poster(&row.model, &row.meta);
    (poster.is_some() || row.model.metadata.is_some()).then(|| row.artwork())
}

/// `DiscoveryResolver.build_episode_artwork/2`: with episode metadata, the
/// show's poster and backdrop and the episode's still as the thumbnail;
/// without, the show's artwork.
pub fn episode_artwork(episode: &episodes::Model, show: &media_items::Model) -> Option<Artwork> {
    let Some(text) = episode.metadata.as_deref() else {
        return item_artwork(show);
    };
    let still = Meta::parse(Some(text)).str("still_path");
    let show = item_artwork(show);
    Some(Artwork {
        poster_url: show.as_ref().and_then(|a| a.poster_url.clone()),
        backdrop_url: show.and_then(|a| a.backdrop_url),
        thumbnail_url: image_url_opt(still.as_deref(), "w300"),
    })
}

/// The version files of a movie (by `media_files.media_item_id`) or an
/// episode (every file covering it), in stored order, through the request's loaders.
pub async fn version_files(ctx: &Context<'_>, key: ItemKey) -> Result<Vec<MediaFile>> {
    let owner = match key {
        ItemKey::Movie(id) => FileOwner::Item(id),
        ItemKey::Episode(id) => FileOwner::CoveredEpisode(id),
    };
    media_files(ctx, owner).await
}

/// `maybe_filter_by_type/2`, `maybe_filter_by_category/2` and `sort_items/3`
/// over `models`, which keep their order unless `sort` is given. A `null`
/// or empty `types` is no filter; an `EPISODE` matches no row.
pub async fn arrange(
    ctx: &Context<'_>,
    models: Vec<media_items::Model>,
    types: Option<&[Option<MediaType>]>,
    category: Option<MediaCategory>,
    sort: Option<SortInput>,
) -> Result<Vec<media_items::Model>> {
    let wanted: Vec<&str> = types
        .unwrap_or_default()
        .iter()
        .flatten()
        .map(|t| match t {
            MediaType::Movie => "movie",
            MediaType::TvShow => "tv_show",
            MediaType::Episode => "episode",
        })
        .collect();
    let mut rows: Vec<_> = models
        .into_iter()
        .filter(|m| wanted.is_empty() || wanted.contains(&m.r#type.as_str()))
        .filter(|m| category.is_none_or(|c| m.category.as_deref() == Some(c.as_str())))
        .map(ItemRow::new)
        .collect();
    if let Some(sort) = sort {
        rows = sorted_rows(ctx, rows, &Sort::from_input(Some(sort))).await?;
    }
    Ok(rows
        .into_iter()
        .map(|r| std::sync::Arc::try_unwrap(r).map_or_else(|a| a.model.clone(), |r| r.model))
        .collect())
}

/// `models` as `ItemBuilder.recently_added_item/2` entries, each added when
/// its content last arrived (`RecentlyAdded.added_at_map/1`), else when its
/// row was inserted.
pub async fn rail_items(
    ctx: &Context<'_>,
    models: Vec<media_items::Model>,
) -> Result<Vec<RecentlyAddedItem>> {
    let ids: Vec<_> = models.iter().map(|m| m.id.0).collect();
    let added = library(ctx).added_at(&ids).await.map_err(gql_err)?;
    Ok(models
        .into_iter()
        .map(|m| {
            let at = added.get(&m.id.0).copied();
            let item = RecentlyAddedItem::from_model(m);
            match at {
                Some(at) => item.with_added_at(GqlDateTime::secs(at)),
                None => item,
            }
        })
        .collect())
}

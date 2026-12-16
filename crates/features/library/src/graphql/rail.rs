//! Helpers for rails other slices build from item rows they chose
//! (favorites, a collection's items): the `types`/`category`/`sort`
//! arguments of `DiscoveryResolver.favorites/3`, then `RecentlyAddedItem`s
//! stamped with the content's arrival.

use async_graphql::{Context, Result};
use mydia_graphql::GqlDateTime;

use super::lists::{Sort, SortInput, sorted_rows};
use super::loaders::library;
use super::types::{ItemRow, MediaCategory, MediaType, RecentlyAddedItem, gql_err};
use crate::entities::media_items;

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

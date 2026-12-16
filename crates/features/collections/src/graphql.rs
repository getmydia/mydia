//! The player GraphQL fields this slice owns, merged by the server into
//! `RootQueryType` and `RootMutationType` (conventions: `mydia_graphql`):
//! `favorites`, `collections`, `collection`, `collectionItems` and
//! `toggleFavorite` (`CollectionResolver`, `DiscoveryResolver.favorites/3`,
//! `PlaybackResolver.toggle_favorite/3`).

#![allow(
    clippy::doc_markdown,
    reason = "doc comments are the GraphQL descriptions, verbatim from Elixir's SDL"
)]

use async_graphql::{Context, ID, MergedObject, Object, Result, SimpleObject};
use mydia_graphql::{CtxExt as _, RequireAuth};
use mydia_library::graphql::{
    MediaCategory, MediaType, RecentlyAddedItem, SortInput, arrange, rail_items,
};
use mydia_library::{Library, poster_url};
use uuid::Uuid;

use crate::service::{CollectionView, Collections, CollectionsError};

/// `first` of `favorites`, `collections` and `collectionItems`.
const DEFAULT_FIRST: i32 = 50;

/// A user-created collection of media items
#[derive(SimpleObject, Clone)]
pub struct Collection {
    pub id: ID,
    pub name: String,
    pub description: Option<String>,
    #[graphql(name = "type")]
    pub kind: String,
    pub visibility: String,
    pub item_count: i32,
    pub poster_paths: Option<Vec<Option<String>>>,
}

impl From<CollectionView> for Collection {
    fn from(c: CollectionView) -> Self {
        Collection {
            id: ID(c.id.to_string()),
            name: c.name,
            description: c.description,
            kind: c.kind,
            visibility: c.visibility,
            item_count: i32::try_from(c.item_count).unwrap_or(i32::MAX),
            poster_paths: Some(c.poster_paths.iter().map(|path| poster_url(path)).collect()),
        }
    }
}

/// Result of toggling favorite status
#[derive(SimpleObject, Clone)]
pub struct ToggleFavoriteResult {
    /// New favorite status
    pub is_favorite: bool,
    /// ID of the media item
    pub media_item_id: ID,
}

/// Root query fields owned by `collections`.
#[derive(Default, MergedObject)]
pub struct CollectionsQuery(FavoritesQuery);

/// Root mutation fields owned by `collections`.
#[derive(Default, MergedObject)]
pub struct CollectionsMutation(FavoritesMutation);

fn service(ctx: &Context<'_>) -> Collections {
    Collections::from_state(&ctx.gql().state)
}

fn gql_err(e: &CollectionsError) -> async_graphql::Error {
    async_graphql::Error::new(e.to_string())
}

/// A negative `first` takes nothing.
fn take(first: Option<i32>) -> usize {
    usize::try_from(first.unwrap_or(DEFAULT_FIRST)).unwrap_or(0)
}

/// An id that is not a UUID names nothing.
fn parse(id: &ID, missing: &CollectionsError) -> Result<Uuid> {
    Uuid::parse_str(&id.0).map_err(|_| gql_err(missing))
}

/// The collection and favorites root fields.
#[derive(Default)]
pub struct FavoritesQuery;

#[Object]
impl FavoritesQuery {
    /// Get the user's favorite items
    #[graphql(guard = "RequireAuth")]
    async fn favorites(
        &self,
        ctx: &Context<'_>,
        #[graphql(default = 50)] first: Option<i32>,
        after: Option<String>,
        types: Option<Vec<Option<MediaType>>>,
        category: Option<MediaCategory>,
        sort: Option<SortInput>,
    ) -> Result<Option<Vec<Option<RecentlyAddedItem>>>> {
        let user = ctx.user()?;
        let service = service(ctx);
        let ids = service
            .favorites(user, usize::MAX, 0)
            .await
            .map_err(|e| gql_err(&e))?;
        let models = Library::from_state(&ctx.gql().state)
            .visible_items(user, &ids)
            .await
            .map_err(|e| async_graphql::Error::new(e.to_string()))?;
        // Filter and sort the whole list, then cut the page: the cursor is
        // a position in it.
        let arranged = arrange(ctx, models, types.as_deref(), category, sort).await?;
        let offset = mydia_graphql::cursor::start_offset(after.as_deref());
        let page: Vec<_> = arranged
            .into_iter()
            .skip(offset)
            .take(take(first))
            .collect();
        Ok(Some(
            rail_items(ctx, page).await?.into_iter().map(Some).collect(),
        ))
    }

    /// List user's collections (excluding system collections)
    #[graphql(guard = "RequireAuth")]
    async fn collections(
        &self,
        ctx: &Context<'_>,
        #[graphql(default = 50)] first: Option<i32>,
    ) -> Result<Option<Vec<Option<Collection>>>> {
        let views = service(ctx)
            .list_first(ctx.user()?, take(first))
            .await
            .map_err(|e| gql_err(&e))?;
        Ok(Some(views.into_iter().map(|v| Some(v.into())).collect()))
    }

    /// Get a single collection by ID
    #[graphql(guard = "RequireAuth")]
    async fn collection(&self, ctx: &Context<'_>, id: ID) -> Result<Option<Collection>> {
        let id = parse(&id, &CollectionsError::NotFound)?;
        match service(ctx)
            .get(ctx.user()?, id)
            .await
            .map_err(|e| gql_err(&e))?
        {
            Some(view) => Ok(Some(view.into())),
            None => Err(gql_err(&CollectionsError::NotFound)),
        }
    }

    /// Get items in a collection
    #[graphql(guard = "RequireAuth")]
    async fn collection_items(
        &self,
        ctx: &Context<'_>,
        collection_id: ID,
        #[graphql(default = 50)] first: Option<i32>,
    ) -> Result<Option<Vec<Option<RecentlyAddedItem>>>> {
        let user = ctx.user()?;
        let id = parse(&collection_id, &CollectionsError::NotFound)?;
        let ids = service(ctx)
            .items(user, id, take(first), 0)
            .await
            .map_err(|e| gql_err(&e))?;
        let models = Library::from_state(&ctx.gql().state)
            .visible_items(user, &ids)
            .await
            .map_err(|e| async_graphql::Error::new(e.to_string()))?;
        Ok(Some(
            rail_items(ctx, models)
                .await?
                .into_iter()
                .map(Some)
                .collect(),
        ))
    }
}

/// `toggleFavorite`.
#[derive(Default)]
pub struct FavoritesMutation;

#[Object]
impl FavoritesMutation {
    /// Toggle favorite status for a media item
    #[graphql(guard = "RequireAuth")]
    async fn toggle_favorite(
        &self,
        ctx: &Context<'_>,
        media_item_id: ID,
    ) -> Result<Option<ToggleFavoriteResult>> {
        let id = parse(&media_item_id, &CollectionsError::ItemNotFound)?;
        let is_favorite = service(ctx)
            .toggle_favorite(ctx.user()?, id)
            .await
            .map_err(|e| gql_err(&e))?;
        Ok(Some(ToggleFavoriteResult {
            is_favorite,
            media_item_id,
        }))
    }
}

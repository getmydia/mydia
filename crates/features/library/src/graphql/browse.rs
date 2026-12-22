//! The browse root queries (`BrowseResolver`): one item, episode, season or
//! library by id, and a season's episodes. Every one needs a signed-in
//! user, and an item the caller's restrictions hide is not found.

use async_graphql::{Context, ID, Object, Result};
use mydia_graphql::{CtxExt as _, RequireAuth};
use uuid::Uuid;

use super::loaders::{self, library};
use super::types::{
    self, Episode, LibraryPath, Movie, Node, TvShow, episode_node, movie_node, parse_id, show_node,
};

/// `browse_queries` from `query_types.ex`.
#[derive(Default)]
pub struct BrowseQuery;

#[Object]
impl BrowseQuery {
    /// Get any node by its global ID
    #[graphql(guard = "RequireAuth")]
    async fn node(&self, ctx: &Context<'_>, id: ID) -> Result<Option<Node>> {
        types::node(ctx, &id).await.map(Some)
    }

    /// List all library paths
    #[graphql(guard = "RequireAuth")]
    async fn libraries(&self, ctx: &Context<'_>) -> Result<Option<Vec<Option<LibraryPath>>>> {
        let Some(hook) = loaders::library_paths(ctx) else {
            return Ok(Some(Vec::new()));
        };
        let paths = hook.list().await.map_err(async_graphql::Error::new)?;
        Ok(Some(
            paths
                .into_iter()
                .map(|p| Some(LibraryPath(std::sync::Arc::new(p))))
                .collect(),
        ))
    }

    /// Get a movie by ID
    #[graphql(guard = "RequireAuth")]
    async fn movie(&self, ctx: &Context<'_>, id: ID) -> Result<Option<Movie>> {
        movie_node(ctx, parse_id(&id, "Movie not found")?)
            .await
            .map(Some)
    }

    /// Get a TV show by ID
    #[graphql(guard = "RequireAuth")]
    async fn tv_show(&self, ctx: &Context<'_>, id: ID) -> Result<Option<TvShow>> {
        show_node(ctx, parse_id(&id, "TV show not found")?)
            .await
            .map(Some)
    }

    /// Get an episode by ID
    #[graphql(guard = "RequireAuth")]
    async fn episode(&self, ctx: &Context<'_>, id: ID) -> Result<Option<Episode>> {
        episode_node(ctx, parse_id(&id, "Episode not found")?)
            .await
            .map(Some)
    }

    /// Get episodes for a specific season of a TV show
    #[graphql(guard = "RequireAuth")]
    async fn season_episodes(
        &self,
        ctx: &Context<'_>,
        show_id: ID,
        season_number: i32,
    ) -> Result<Option<Vec<Option<Episode>>>> {
        // A malformed id matches no show, as on SQLite.
        let Ok(show) = Uuid::parse_str(&show_id) else {
            return Ok(Some(Vec::new()));
        };
        let mut eps: Vec<_> = library(ctx)
            .episodes_of(ctx.user()?, show)
            .await
            .map_err(types::gql_err)?
            .into_iter()
            .filter(|e| e.season_number == season_number)
            .collect();
        eps.sort_by_key(|e| e.episode_number);
        Ok(Some(
            eps.into_iter().map(|e| Some(Episode::new(e))).collect(),
        ))
    }
}

//! The Library API schema (`MydiaWeb.LibrarySchema`): separate from the
//! player schema, served at `/api/library/graphql` with `analyze_complexity:
//! true, max_complexity: 2000`.

mod mutation;
mod query;
pub mod types;

use std::collections::HashMap;
use std::sync::Arc;

use async_graphql::indexmap::IndexMap;
use async_graphql::{
    Context, EmptySubscription, Error, ErrorExtensions as _, Name, PathSegment, Response, Schema,
    Value,
};
use mydia_core::auth::Principal;
use mydia_graphql::errors::{ComplexityLimit, RootCosts};
use mydia_http::AppState;
use mydia_library::Library;
use uuid::Uuid;

pub use mutation::Mutation;
pub use query::Query;
use types::{MediaItem, QualityProfile};

/// `max_complexity` on `/api/library/graphql`.
pub const MAX_COMPLEXITY: usize = 2000;

/// The Library API schema type.
pub type LibrarySchema = Schema<Query, Mutation, EmptySubscription>;

/// The schema, as served: no suggestions in validation messages (Absinthe
/// adds none), Absinthe's complexity analysis with the fields' own costs.
pub fn schema() -> LibrarySchema {
    Schema::build(Query, Mutation, EmptySubscription)
        .disable_suggestions()
        .extension(ComplexityLimit::with_root_costs(
            MAX_COMPLEXITY,
            root_costs(),
        ))
        .finish()
}

/// The schema's SDL, for the parity gate.
pub fn sdl() -> String {
    schema().sdl()
}

/// The root fields' declared complexity: `lookup`, `addMovie` and
/// `addTvShow` cost 20 and `downloads` 50 per call whatever they select;
/// the paged feeds cost their page size (clamped to `1..=200`, defaulting
/// to 50 for `mediaItemChanges` and 100 for `events`) times their
/// children (`Paging.cost/4`).
fn root_costs() -> RootCosts {
    Arc::new(|field, args, children| {
        let page = |default: i64| {
            let first = match args.get("first") {
                Some(Value::Number(n)) => n.as_i64().unwrap_or(default),
                _ => default,
            };
            usize::try_from(first.clamp(1, 200)).unwrap_or(1) * children
        };
        match field {
            "lookup" | "addMovie" | "addTvShow" => Some(20),
            "downloads" => Some(50),
            "mediaItemChanges" => Some(page(50)),
            "events" => Some(page(100)),
            _ => None,
        }
    })
}

/// Request data every resolver reads (`MydiaWeb.Plugs.LibraryApiContext`).
#[derive(Clone)]
pub struct LibCtx {
    pub state: AppState,
    /// Always an admin: the route refuses every other key. A database key
    /// acts as its owner; the environment key has a nil user id and
    /// [`mydia_core::auth::AuthMethod::LibraryEnvKey`].
    pub principal: Principal,
}

/// Every action a Library API root field declares (`Policy.actions/0`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Action {
    ReadLibrary,
    ReadDownloads,
    ReadEvents,
    ManageLibrary,
    Search,
    ManageDownloads,
}

/// Marks an error on a non-null root field, so [`finish`] nulls `data` as
/// Absinthe's null propagation does. Removed before the response is sent.
const NULLS_PARENT: &str = "__nullsParent";

/// An error with `extensions.code`.
pub(crate) fn coded(message: impl Into<String>, code: &'static str) -> Error {
    Error::new(message).extend_with(move |_, e| e.set("code", code))
}

/// `INVALID_INPUT` (`Paging`, `identify/1`, ...).
pub(crate) fn invalid_input(message: impl Into<String>) -> Error {
    coded(message, "INVALID_INPUT")
}

/// An unexpected failure, logged; Elixir would crash the request.
pub(crate) fn internal(err: impl std::fmt::Display) -> Error {
    tracing::error!(error = %err, "Library API request failed");
    Error::new("Internal server error")
}

/// The answer for a mutation whose machinery has not been ported yet.
// SIMPLIFIED(library_api): every caller is a stub for a field whose slice is not ported (ledger `wip`). Replace each call with the real resolver.
pub(crate) fn not_available(what: &str) -> Error {
    Error::new(format!("{what} is not available yet"))
}

/// Marks `err` as an error of a non-null root field.
pub(crate) fn non_null(err: Error) -> Error {
    err.extend_with(|_, e| e.set(NULLS_PARENT, true))
}

impl LibCtx {
    pub(crate) fn of<'a>(ctx: &'a Context<'_>) -> &'a LibCtx {
        ctx.data_unchecked::<LibCtx>()
    }

    pub(crate) fn library(&self) -> Library {
        Library::from_state(&self.state)
    }

    /// `Middleware.Authorize`: `forbidden` with code `FORBIDDEN` unless the
    /// principal may perform `action` (`Policy.permit?/2`: admins only).
    pub(crate) fn authorize(&self, _action: Action) -> Result<(), Error> {
        if self.principal.is_admin() {
            Ok(())
        } else {
            Err(coded("forbidden", "FORBIDDEN"))
        }
    }

    /// Every quality profile by id, for the items of one response.
    pub(crate) async fn profiles(&self) -> Result<HashMap<Uuid, QualityProfile>, Error> {
        Ok(mydia_quality::profiles::profile_names(&self.state.db)
            .await
            .map_err(internal)?
            .into_iter()
            .map(|p| {
                (
                    p.id,
                    QualityProfile {
                        id: async_graphql::ID(p.id.to_string()),
                        name: p.name,
                    },
                )
            })
            .collect())
    }

    /// The items of `ids` that are live, keyed by id: each with its
    /// marker's `changed_at` as `updatedAt`. A tombstoned or missing item is
    /// absent; a live item without a marker is the invariant error.
    pub(crate) async fn items(&self, ids: &[Uuid]) -> Result<HashMap<Uuid, MediaItem>, Error> {
        if ids.is_empty() {
            return Ok(HashMap::new());
        }
        let items = self.library().api_items(ids).await.map_err(internal)?;
        let found: Vec<Uuid> = items.iter().map(|i| i.id).collect();
        let changed = crate::revisions::live_changed_at(&self.state.db, &found)
            .await
            .map_err(|e| match e {
                crate::revisions::LiveError::Db(err) => internal(err),
                missing @ crate::revisions::LiveError::Missing(_) => {
                    Error::new(missing.to_string())
                }
            })?;
        let profiles = self.profiles().await?;
        Ok(items
            .into_iter()
            .filter_map(|item| {
                let changed_at = changed.get(&item.id).copied().flatten()?;
                let profile = item
                    .quality_profile_id
                    .and_then(|q| profiles.get(&q).cloned());
                Some((item.id, MediaItem::new(&item, changed_at, profile)))
            })
            .collect())
    }

    /// One live item (see [`LibCtx::items`]).
    pub(crate) async fn item(&self, id: Uuid) -> Result<Option<MediaItem>, Error> {
        Ok(self.items(&[id]).await?.remove(&id))
    }
}

/// Runs `request` with `ctx` and makes the response read as Absinthe's.
pub async fn execute(
    schema: &LibrarySchema,
    request: async_graphql::Request,
    ctx: LibCtx,
) -> Response {
    let mut resp = schema.execute(request.data(ctx)).await;
    finish(&mut resp);
    resp
}

/// Absinthe's error text and null propagation:
///
/// - `Unknown field "f" on type "T".` is Absinthe's `Cannot query field ...`.
/// - A failed nullable field is `null` in `data`; a failed non-null root
///   field (marked by [`non_null`]) makes `data` `null`, since every root
///   field but `mediaItem` is non-null.
fn finish(resp: &mut Response) {
    let mut null_data = false;
    for error in &mut resp.errors {
        if let Some(rest) = error.message.strip_prefix("Unknown field ") {
            error.message = format!("Cannot query field {rest}");
        }
        let marked = error
            .extensions
            .as_ref()
            .is_some_and(|ext| ext.get(NULLS_PARENT).is_some());
        if let Some(ext) = error.extensions.as_mut() {
            ext.unset(NULLS_PARENT);
            if ext.get("code").is_none() {
                error.extensions = None;
            }
        }
        if marked {
            null_data = true;
        } else if !error.path.is_empty() {
            null_at(&mut resp.data, &error.path);
        }
    }
    if null_data {
        resp.data = Value::Null;
    }
}

/// Sets the first missing key along `path` to `null`.
fn null_at(data: &mut Value, path: &[PathSegment]) {
    if matches!(data, Value::Null) {
        *data = Value::Object(IndexMap::new());
    }
    let mut node = data;
    for segment in path {
        node = match (node, segment) {
            (Value::Object(map), PathSegment::Field(key)) => {
                let key = Name::new(key);
                if !map.contains_key(&key) {
                    map.insert(key, Value::Null);
                    return;
                }
                match map.get_mut(&key) {
                    Some(next) => next,
                    None => return,
                }
            }
            (Value::List(items), PathSegment::Index(i)) => match items.get_mut(*i) {
                Some(next) => next,
                None => return,
            },
            _ => return,
        };
    }
}

/// The response body: Absinthe keeps `extensions` as an object (unlike the
/// player schema's `details`), and leaves `data` out when the request
/// failed before execution.
pub fn to_json(resp: &Response) -> serde_json::Value {
    let mut body = serde_json::to_value(resp).unwrap_or_default();
    if let Some(obj) = body.as_object_mut()
        && obj.get("data").is_some_and(serde_json::Value::is_null)
        && obj.contains_key("errors")
        && resp.errors.iter().all(|e| e.path.is_empty())
    {
        obj.remove("data");
    }
    body
}

//! Root query fields (`MydiaWeb.LibrarySchema.QueryTypes` and resolvers).

use std::collections::HashMap;

use async_graphql::{Context, Error, ID, Object, Result};
use chrono::{DurationRound as _, TimeDelta};
use mydia_graphql::GqlDateTime;
use mydia_library::api_items::ExternalId;
use mydia_library::hooks::LibraryPathDirectory;
use mydia_metadata::image_url::poster_url;
use mydia_metadata::{MediaKind, Metadata, Provider, SearchOptions, SearchResult};
use mydia_system::System;
use uuid::Uuid;

use super::types::{
    ClientConfigState, Download, DownloadClient, DownloadFilter, DownloadStatus, Episode, Event,
    EventConnection, EventEdge, Indexer, Json, LibraryPath, LibraryPathType, LookupResult,
    MediaItem, MediaItemChange, MediaItemChangeConnection, MediaItemChangeEdge, MediaType,
    MetadataProvider, PageInfo, QualityProfile, Severity,
};
use super::{Action, LibCtx, coded, internal, invalid_input, non_null};
use crate::event_feed::{self, TypesError};
use crate::revisions;

/// Largest page either feed returns.
const MAX_FIRST: i32 = 200;

/// `Paging.page_size/3`: `first` must be within `1..=200`.
fn page_size(first: Option<i32>, default: i32) -> Result<u64> {
    let first = first.unwrap_or(default);
    if (1..=MAX_FIRST).contains(&first) {
        Ok(u64::try_from(first).unwrap_or(1))
    } else {
        Err(invalid_input(format!(
            "first must be between 1 and {MAX_FIRST}, got {first}"
        )))
    }
}

pub struct Query;

// Root query fields. (A doc comment would become a description, which
// Absinthe's root types do not have.)
#[allow(
    clippy::unused_async,
    clippy::similar_names,
    reason = "async-graphql resolvers are async; tmdbId and tvdbId are the schema's names"
)]
#[Object(name = "RootQueryType")]
impl Query {
    /// Quality profiles available to assign
    async fn quality_profiles(&self, ctx: &Context<'_>) -> Result<Vec<QualityProfile>> {
        let lib = LibCtx::of(ctx);
        let run = async {
            lib.authorize(Action::ReadLibrary)?;
            let mut profiles: Vec<QualityProfile> =
                mydia_quality::profiles::profile_names(&lib.state.db)
                    .await
                    .map_err(internal)?
                    .into_iter()
                    .map(|p| QualityProfile {
                        id: ID(p.id.to_string()),
                        name: p.name,
                    })
                    .collect();
            profiles.shrink_to_fit();
            Ok(profiles)
        };
        run.await.map_err(non_null)
    }

    /// Library paths available to add media into
    async fn library_paths(&self, ctx: &Context<'_>) -> Result<Vec<LibraryPath>> {
        let lib = LibCtx::of(ctx);
        let run = async {
            lib.authorize(Action::ReadLibrary)?;
            let Some(dir) = lib.state.services.get::<dyn LibraryPathDirectory>() else {
                return Ok(Vec::new());
            };
            Ok(dir
                .list()
                .await
                .map_err(internal)?
                .into_iter()
                .filter_map(|p| {
                    Some(LibraryPath {
                        r#type: LibraryPathType::parse(&p.r#type)?,
                        id: ID(p.id),
                        path: p.path,
                    })
                })
                .collect())
        };
        run.await.map_err(non_null)
    }

    /// Search a metadata provider for titles not yet in the library
    async fn lookup(
        &self,
        ctx: &Context<'_>,
        query: String,
        #[graphql(name = "type")] r#type: MediaType,
        year: Option<i32>,
    ) -> Result<Vec<LookupResult>> {
        let lib = LibCtx::of(ctx);
        let run = async {
            lib.authorize(Action::ReadLibrary)?;
            let kind = match r#type {
                MediaType::Movie => MediaKind::Movie,
                MediaType::TvShow => MediaKind::TvShow,
            };
            let opts = SearchOptions {
                media_type: Some(kind),
                year,
                ..SearchOptions::default()
            };
            let results = match Metadata::from_state(&lib.state).search(&query, &opts).await {
                Ok(results) => results,
                Err(reason) => {
                    tracing::warn!(%reason, "Library API lookup failed");
                    return Err(coded("Metadata lookup failed", "METADATA_UNAVAILABLE"));
                }
            };
            build_lookup_results(lib, results).await
        };
        run.await.map_err(non_null)
    }

    /// One media item, by id or by an external id
    async fn media_item(
        &self,
        ctx: &Context<'_>,
        id: Option<ID>,
        #[graphql(name = "type")] r#type: Option<MediaType>,
        tmdb_id: Option<i32>,
        tvdb_id: Option<i32>,
        imdb_id: Option<String>,
    ) -> Result<Option<MediaItem>> {
        let lib = LibCtx::of(ctx);
        lib.authorize(Action::ReadLibrary)?;
        // Exactly one identifier: two could name different items.
        let provided = usize::from(id.is_some())
            + usize::from(tmdb_id.is_some())
            + usize::from(tvdb_id.is_some())
            + usize::from(imdb_id.is_some());
        if provided == 0 {
            return Err(invalid_input("Provide one of id, tmdbId, tvdbId or imdbId"));
        }
        if provided > 1 {
            return Err(invalid_input("Provide exactly one identifier"));
        }
        let found = if let Some(id) = id {
            let id =
                crate::add::cast_uuid(&id).ok_or_else(|| invalid_input("Invalid media item id"))?;
            Some(id)
        } else {
            let external = match (tmdb_id, tvdb_id, imdb_id) {
                (Some(_), _, _) if r#type.is_none() => {
                    return Err(invalid_input(
                        "tmdbId requires type: TMDB numbers movies and TV shows separately",
                    ));
                }
                (Some(tmdb), _, _) => ExternalId::Tmdb(tmdb),
                (_, Some(tvdb), _) => ExternalId::Tvdb(tvdb),
                (_, _, Some(imdb)) => ExternalId::Imdb(imdb),
                (None, None, None) => return Ok(None),
            };
            lib.library()
                .find_by_external_id(&external, r#type.map(MediaType::as_str))
                .await
                .map_err(internal)?
        };
        match found {
            Some(id) => lib.item(id).await,
            None => Ok(None),
        }
    }

    /// Media item changes, oldest revision first. Includes deletions.
    async fn media_item_changes(
        &self,
        ctx: &Context<'_>,
        #[graphql(default_with = "Some(50)")] first: Option<i32>,
        after: Option<String>,
    ) -> Result<MediaItemChangeConnection> {
        let lib = LibCtx::of(ctx);
        let run = async {
            lib.authorize(Action::ReadLibrary)?;
            let first = page_size(first, 50)?;
            let after_revision = match &after {
                None => None,
                Some(c) => Some(
                    revisions::decode_cursor(c).ok_or_else(|| invalid_input("Invalid cursor"))?,
                ),
            };
            let mut rows = revisions::list(&lib.state.db, after_revision, first + 1)
                .await
                .map_err(internal)?;
            let has_next = rows.len() > usize::try_from(first).unwrap_or(usize::MAX);
            rows.truncate(usize::try_from(first).unwrap_or(usize::MAX));
            let Some(last) = rows.last() else {
                // An empty page repeats the cursor the client sent.
                return Ok(MediaItemChangeConnection {
                    edges: Vec::new(),
                    page_info: PageInfo {
                        has_next_page: false,
                        end_cursor: after,
                    },
                });
            };
            let end_cursor = revisions::encode_cursor(last.revision);
            let live: Vec<Uuid> = rows
                .iter()
                .filter(|m| !m.deleted)
                .map(|m| m.media_item_id)
                .collect();
            let items = items_without_markers(lib, &live, &rows).await?;
            let edges = rows
                .into_iter()
                .map(|marker| {
                    // A live marker whose item cannot be read back is
                    // reported as a tombstone: the item is gone.
                    let item = if marker.deleted {
                        None
                    } else {
                        items.get(&marker.media_item_id).cloned()
                    };
                    MediaItemChangeEdge {
                        cursor: revisions::encode_cursor(marker.revision),
                        node: MediaItemChange {
                            media_item_id: ID(marker.media_item_id.to_string()),
                            deleted: item.is_none(),
                            changed_at: GqlDateTime::usec(marker.changed_at),
                            media_item: item,
                        },
                    }
                })
                .collect();
            Ok(MediaItemChangeConnection {
                edges,
                page_info: PageInfo {
                    has_next_page: has_next,
                    end_cursor: Some(end_cursor),
                },
            })
        };
        run.await.map_err(non_null)
    }

    /// The download queue and history. Contacts every configured client.
    #[allow(
        clippy::cast_precision_loss,
        reason = "Download byte sizes are GraphQL Floats over Elixir's integer columns"
    )]
    async fn downloads(
        &self,
        ctx: &Context<'_>,
        #[graphql(default_with = "Some(DownloadFilter::Active)")] filter: Option<DownloadFilter>,
    ) -> Result<Vec<Download>> {
        let lib = LibCtx::of(ctx);
        let run = async {
            lib.authorize(Action::ReadDownloads)?;
            let filter = match filter.unwrap_or(DownloadFilter::Active) {
                DownloadFilter::All => "all",
                DownloadFilter::Active => "active",
                DownloadFilter::Completed => "completed",
                DownloadFilter::Imported => "imported",
                DownloadFilter::Failed => "failed",
            };
            let service = mydia_downloads::Downloads::from_state(&lib.state);
            let rows = service
                .list_downloads_with_status(&mydia_downloads::history::ListDownloads {
                    filter: Some(filter.to_owned()),
                    bounded: true,
                    ..mydia_downloads::history::ListDownloads::default()
                })
                .await
                .map_err(internal)?;

            // Hydrate every referenced show/movie and episode in batches, as
            // Elixir's `hydrate_associations/1` does.
            let mut show_by_episode: HashMap<Uuid, Uuid> = HashMap::new();
            let mut episode_ids: Vec<Uuid> = rows.iter().filter_map(|r| r.episode_id).collect();
            episode_ids.sort_unstable();
            episode_ids.dedup();
            let library = lib.library();
            for episode_id in episode_ids {
                if let Some(show) = library.episode_show(episode_id).await.map_err(internal)? {
                    show_by_episode.insert(episode_id, show);
                }
            }
            let mut item_ids: Vec<Uuid> = rows.iter().filter_map(|r| r.media_item_id).collect();
            item_ids.extend(show_by_episode.values().copied());
            item_ids.sort_unstable();
            item_ids.dedup();
            let items = lib.items(&item_ids).await?;
            let mut episodes: HashMap<Uuid, Episode> = HashMap::new();
            for item in items.values() {
                for ep in &item.all_episodes {
                    episodes.insert(ep.id, Episode::from(ep));
                }
            }

            let mut out = Vec::with_capacity(rows.len());
            for row in rows {
                let download_client = row.download_client.as_ref().map(|name| DownloadClient {
                    name: name.clone(),
                    state: ClientConfigState::parse(row.client_config_state.as_deref()),
                });
                let indexer = row.indexer.clone().map(|name| Indexer { name });
                let media_item = row.media_item_id.and_then(|id| items.get(&id).cloned());
                let episode = row.episode_id.and_then(|id| episodes.get(&id).cloned());
                out.push(Download {
                    id: ID(row.id.to_string()),
                    title: row.title,
                    status: DownloadStatus::parse(&row.status),
                    progress: Some(row.progress),
                    size_bytes: Some(row.size as f64),
                    downloaded_bytes: Some(row.downloaded as f64),
                    eta_seconds: row.eta.and_then(|v| i32::try_from(v).ok()),
                    download_client,
                    indexer,
                    error_message: row.error_message,
                    import_failure_reason: row.import_failure_reason,
                    import_failed_at: row.import_failed_at.map(GqlDateTime::secs),
                    media_item,
                    episode,
                    added_at: GqlDateTime::secs(row.inserted_at),
                });
            }
            Ok(out)
        };
        run.await.map_err(non_null)
    }

    /// Library activity, oldest first. Best-effort: the docs explain the limits.
    async fn events(
        &self,
        ctx: &Context<'_>,
        #[graphql(default_with = "Some(100)")] first: Option<i32>,
        after: Option<String>,
        #[graphql(desc = "Defaults to every published type")] types: Option<Vec<String>>,
    ) -> Result<EventConnection> {
        let lib = LibCtx::of(ctx);
        let run = async {
            lib.authorize(Action::ReadEvents)?;
            let first = page_size(first, 100)?;
            let after_key = match &after {
                None => None,
                Some(c) => Some(
                    event_feed::decode_cursor(c).ok_or_else(|| invalid_input("Invalid cursor"))?,
                ),
            };
            let types = event_feed::types(types).map_err(|e| match e {
                TypesError::Unknown(unknown) => {
                    invalid_input(format!("Unknown event types: {}", unknown.join(", ")))
                }
                TypesError::Empty => invalid_input(
                    "types must name at least one event type, or be omitted entirely to receive every published type",
                ),
            })?;
            let settled = (lib.state.clock.now() - TimeDelta::seconds(event_feed::SETTLE_SECONDS))
                .duration_trunc(TimeDelta::seconds(1))
                .map_err(internal)?;
            let system = System::new(lib.state.db.clone(), lib.state.clock.clone());
            let mut rows = system
                .event_feed(&types, after_key, settled, first + 1)
                .await
                .map_err(internal)?;
            let has_next = rows.len() > usize::try_from(first).unwrap_or(usize::MAX);
            rows.truncate(usize::try_from(first).unwrap_or(usize::MAX));
            let Some(last) = rows.last() else {
                return Ok(EventConnection {
                    edges: Vec::new(),
                    page_info: PageInfo {
                        has_next_page: false,
                        end_cursor: after,
                    },
                });
            };
            let end_cursor = event_feed::encode_cursor(last.inserted_at, last.id);
            let edges =
                rows.into_iter()
                    .map(|e| EventEdge {
                        cursor: event_feed::encode_cursor(e.inserted_at, e.id),
                        node: Event {
                            id: ID(e.id.to_string()),
                            r#type: e.kind,
                            occurred_at: GqlDateTime::secs(e.inserted_at),
                            severity: Severity::parse(&e.severity).unwrap_or(Severity::Info),
                            resource_type: e.resource_type,
                            resource_id: e.resource_id.map(|id| ID(id.to_string())),
                            data: Json(e.metadata.unwrap_or_else(|| {
                                serde_json::Value::Object(serde_json::Map::new())
                            })),
                        },
                    })
                    .collect();
            Ok(EventConnection {
                edges,
                page_info: PageInfo {
                    has_next_page: has_next,
                    end_cursor: Some(end_cursor),
                },
            })
        };
        run.await.map_err(non_null)
    }
}

/// The page's live items, keyed by id. The markers were just read, so each
/// item's `updatedAt` is its marker's `changed_at` from the page itself
/// (`MediaItemChanges.live_change/2`), not a second read.
async fn items_without_markers(
    lib: &LibCtx,
    live: &[Uuid],
    page: &[revisions::Marker],
) -> Result<HashMap<Uuid, MediaItem>, Error> {
    if live.is_empty() {
        return Ok(HashMap::new());
    }
    let items = lib
        .library()
        .api_items_as_stored(live)
        .await
        .map_err(internal)?;
    let profiles = lib.profiles().await?;
    let changed: HashMap<Uuid, _> = page
        .iter()
        .map(|m| (m.media_item_id, m.changed_at))
        .collect();
    Ok(items
        .into_iter()
        .filter_map(|item| {
            let changed_at = *changed.get(&item.id)?;
            let profile = item
                .quality_profile_id
                .and_then(|q| profiles.get(&q).cloned());
            Some((item.id, MediaItem::new(&item, changed_at, profile)))
        })
        .collect())
}

#[allow(clippy::similar_names, reason = "tmdb and tvdb are distinct providers")]
async fn build_lookup_results(
    lib: &LibCtx,
    results: Vec<SearchResult>,
) -> Result<Vec<LookupResult>> {
    let mut tmdb_by_kind: HashMap<MediaKind, Vec<i64>> = HashMap::new();
    let mut tvdb_by_kind: HashMap<MediaKind, Vec<i64>> = HashMap::new();

    for result in &results {
        if let Ok(id) = result.provider_id.parse::<i64>() {
            match result.provider {
                Provider::Tmdb => tmdb_by_kind.entry(result.media_type).or_default().push(id),
                Provider::Tvdb => tvdb_by_kind.entry(result.media_type).or_default().push(id),
            }
        }
    }

    let mut matched_ids: HashMap<(Provider, MediaKind, String), Uuid> = HashMap::new();
    let library = lib.library();
    for kind in [MediaKind::Movie, MediaKind::TvShow] {
        let tmdb_ids = tmdb_by_kind.remove(&kind).unwrap_or_default();
        let tvdb_ids = tvdb_by_kind.remove(&kind).unwrap_or_default();
        if tmdb_ids.is_empty() && tvdb_ids.is_empty() {
            continue;
        }
        let statuses = library
            .library_status(&lib.principal, kind.as_str(), &tmdb_ids, &tvdb_ids)
            .await
            .map_err(internal)?;
        for s in statuses {
            if let Some(tmdb) = s.tmdb_id {
                matched_ids.insert((Provider::Tmdb, kind, tmdb.to_string()), s.id);
            }
            if let Some(tvdb) = s.tvdb_id {
                matched_ids.insert((Provider::Tvdb, kind, tvdb.to_string()), s.id);
            }
        }
    }

    let mut unique_ids: Vec<Uuid> = matched_ids.values().copied().collect();
    unique_ids.sort();
    unique_ids.dedup();
    let by_item_id = lib.items(&unique_ids).await?;

    Ok(results
        .into_iter()
        .map(|result| {
            let in_library = matched_ids
                .get(&(
                    result.provider,
                    result.media_type,
                    result.provider_id.clone(),
                ))
                .and_then(|id| by_item_id.get(id).cloned());
            LookupResult {
                provider: match result.provider {
                    Provider::Tmdb => MetadataProvider::Tmdb,
                    Provider::Tvdb => MetadataProvider::Tvdb,
                },
                provider_id: result.provider_id.clone(),
                r#type: match result.media_type {
                    MediaKind::Movie => MediaType::Movie,
                    MediaKind::TvShow => MediaType::TvShow,
                },
                title: result.display_title().unwrap_or_default().to_owned(),
                year: result.year,
                overview: result.overview,
                poster_url: poster_url(result.poster_path.as_deref()),
                imdb_id: result.imdb_id,
                in_library,
            }
        })
        .collect())
}

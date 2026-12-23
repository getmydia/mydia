//! The request's `DataLoader`s, kept in [`mydia_graphql::GqlCtx::loaders`]:
//! one per library read and per hook, so a page of items costs one query
//! (or one hook call) per kind of field rather than one per item.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use async_graphql::dataloader::{DataLoader, Loader};
use async_graphql::{Context, Error};
use mydia_core::auth::Principal;
use mydia_graphql::CtxExt as _;
use uuid::Uuid;

use crate::browse::{SegmentData, ShowBundle};
use crate::entities::media_files;
use crate::files::PlayableFile;
use crate::hooks::{
    FavoriteState, ItemKey, LibraryPathDirectory, MediaPreferences, ProgressData, SubtitlePrefData,
    SubtitleTrackData, SubtitleTracks, WatchState,
};
use crate::{Library, LibraryError};

/// A loader failure, as the field's error message.
type LoadError = Arc<String>;

#[expect(clippy::needless_pass_by_value, reason = "a `map_err` adapter")]
fn load_err(e: impl ToString) -> LoadError {
    Arc::new(e.to_string())
}

/// A loader failure as the field's error.
pub(crate) fn field_err(e: &LoadError) -> Error {
    Error::new(e.as_str())
}

/// The library service over the request's state.
pub(crate) fn library(ctx: &Context<'_>) -> Library {
    Library::from_state(&ctx.gql().state)
}

/// The signed-in caller, if any.
pub(crate) fn viewer<'a>(ctx: &'a Context<'_>) -> Option<&'a Principal> {
    ctx.gql().principal.as_ref()
}

/// The request's loader of type `L`, built on first use.
fn loader<L: Loader<K> + Send + Sync + 'static, K>(
    ctx: &Context<'_>,
    init: impl FnOnce() -> L,
) -> Arc<DataLoader<L>>
where
    K: Send + Sync + std::hash::Hash + Eq + Clone + 'static,
{
    ctx.gql()
        .loaders
        .get_or_init(|| DataLoader::new(init(), tokio::spawn))
}

fn hook<T: ?Sized + Send + Sync + 'static>(ctx: &Context<'_>) -> Option<Arc<T>> {
    ctx.gql().state.services.get::<T>()
}

/// `WatchStatus.load_shows/2` per show.
pub(crate) struct ShowBundles(Library);

impl Loader<Uuid> for ShowBundles {
    type Value = ShowBundle;
    type Error = LoadError;

    async fn load(&self, keys: &[Uuid]) -> Result<HashMap<Uuid, ShowBundle>, LoadError> {
        self.0.show_bundles(keys).await.map_err(load_err)
    }
}

/// A show's bundle (empty for an unknown show).
pub(crate) async fn show_bundle(ctx: &Context<'_>, show: Uuid) -> Result<ShowBundle, Error> {
    let l = loader(ctx, || ShowBundles(library(ctx)));
    Ok(l.load_one(show)
        .await
        .map_err(|e| field_err(&e))?
        .unwrap_or_default())
}

/// Whose version files to load.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) enum FileOwner {
    /// `MediaItem.media_files`, in stored order.
    Item(Uuid),
    /// A movie's `files` (`get_media_files_for_item/1`).
    Movie(Uuid),
    /// By `media_files.episode_id` (`get_media_files_for_episode/1`).
    Episode(Uuid),
    /// Through `media_file_episodes` (`Episode.media_files`): also the file
    /// of a later episode in a multi-episode file.
    CoveredEpisode(Uuid),
}

pub(crate) struct Files(Library);

impl Loader<FileOwner> for Files {
    type Value = Vec<media_files::Model>;
    type Error = LoadError;

    async fn load(
        &self,
        keys: &[FileOwner],
    ) -> Result<HashMap<FileOwner, Vec<media_files::Model>>, LoadError> {
        let (mut items, mut movies) = (Vec::new(), Vec::new());
        let (mut eps, mut covered) = (Vec::new(), Vec::new());
        for k in keys {
            match k {
                FileOwner::Item(id) => items.push(*id),
                FileOwner::Movie(id) => movies.push(*id),
                FileOwner::Episode(id) => eps.push(*id),
                FileOwner::CoveredEpisode(id) => covered.push(*id),
            }
        }
        let mut out = HashMap::new();
        if !items.is_empty() {
            let files = self.0.item_files(&items).await.map_err(load_err)?;
            out.extend(files.into_iter().map(|(k, v)| (FileOwner::Item(k), v)));
        }
        if !movies.is_empty() {
            let files = self.0.listed_item_files(&movies).await.map_err(load_err)?;
            out.extend(files.into_iter().map(|(k, v)| (FileOwner::Movie(k), v)));
        }
        if !eps.is_empty() {
            let files = self.0.episode_files_by_id(&eps).await.map_err(load_err)?;
            out.extend(files.into_iter().map(|(k, v)| (FileOwner::Episode(k), v)));
        }
        if !covered.is_empty() {
            let files = self.0.covering_episode_files(&covered);
            let files = files.await.map_err(load_err)?;
            out.extend(
                files
                    .into_iter()
                    .map(|(k, v)| (FileOwner::CoveredEpisode(k), v)),
            );
        }
        Ok(out)
    }
}

/// The owner's version files, in the owner's order.
pub(crate) async fn files(
    ctx: &Context<'_>,
    owner: FileOwner,
) -> Result<Vec<media_files::Model>, Error> {
    let l = loader(ctx, || Files(library(ctx)));
    Ok(l.load_one(owner)
        .await
        .map_err(|e| field_err(&e))?
        .unwrap_or_default())
}

/// Library roots by `library_paths.id`.
pub(crate) struct Roots(Arc<dyn LibraryPathDirectory>);

impl Loader<Uuid> for Roots {
    type Value = String;
    type Error = LoadError;

    async fn load(&self, keys: &[Uuid]) -> Result<HashMap<Uuid, String>, LoadError> {
        self.0.roots(keys).await.map_err(load_err)
    }
}

/// The root of the library `id`, when known.
pub(crate) async fn root(ctx: &Context<'_>, id: Option<Uuid>) -> Result<Option<String>, Error> {
    let (Some(id), Some(hook)) = (id, hook::<dyn LibraryPathDirectory>(ctx)) else {
        return Ok(None);
    };
    let l = loader(ctx, || Roots(hook));
    l.load_one(id).await.map_err(|e| field_err(&e))
}

pub(crate) struct Segments(Library);

impl Loader<Uuid> for Segments {
    type Value = Vec<SegmentData>;
    type Error = LoadError;

    async fn load(&self, keys: &[Uuid]) -> Result<HashMap<Uuid, Vec<SegmentData>>, LoadError> {
        self.0.segments(keys).await.map_err(load_err)
    }
}

/// The file's segments shown to players.
pub(crate) async fn segments(ctx: &Context<'_>, file: Uuid) -> Result<Vec<SegmentData>, Error> {
    let l = loader(ctx, || Segments(library(ctx)));
    Ok(l.load_one(file)
        .await
        .map_err(|e| field_err(&e))?
        .unwrap_or_default())
}

/// [`PlayableFile`]s by file id, for the hooks that need one.
pub(crate) struct Playables(Library);

impl Loader<Uuid> for Playables {
    type Value = PlayableFile;
    type Error = LoadError;

    async fn load(&self, keys: &[Uuid]) -> Result<HashMap<Uuid, PlayableFile>, LoadError> {
        let rows = self.0.files_by_id(keys).await.map_err(load_err)?;
        let files = self.0.playables(rows).await.map_err(load_err)?;
        Ok(files.into_iter().map(|f| (f.id, f)).collect())
    }
}

/// The file `id` as a [`PlayableFile`]. The caller reached it through a
/// visible item.
pub(crate) async fn playable(ctx: &Context<'_>, id: Uuid) -> Result<PlayableFile, Error> {
    let l = loader(ctx, || Playables(library(ctx)));
    l.load_one(id)
        .await
        .map_err(|e| field_err(&e))?
        .ok_or_else(|| field_err(&load_err(LibraryError::NotFound)))
}

pub(crate) struct Progress {
    hook: Arc<dyn WatchState>,
    user: Principal,
}

impl Loader<ItemKey> for Progress {
    type Value = ProgressData;
    type Error = LoadError;

    async fn load(&self, keys: &[ItemKey]) -> Result<HashMap<ItemKey, ProgressData>, LoadError> {
        self.hook.progress(&self.user, keys).await.map_err(load_err)
    }
}

/// The viewer's progress rows for `keys` (none for an anonymous caller or
/// without a hook).
pub(crate) async fn progress(
    ctx: &Context<'_>,
    keys: &[ItemKey],
) -> Result<HashMap<ItemKey, ProgressData>, Error> {
    let (Some(user), Some(hook)) = (viewer(ctx), hook::<dyn WatchState>(ctx)) else {
        return Ok(HashMap::new());
    };
    if keys.is_empty() {
        return Ok(HashMap::new());
    }
    let user = user.clone();
    let l = loader(ctx, || Progress { hook, user });
    l.load_many(keys.iter().copied())
        .await
        .map_err(|e| field_err(&e))
}

/// The viewer's progress row for `key`.
pub(crate) async fn progress_one(
    ctx: &Context<'_>,
    key: ItemKey,
) -> Result<Option<ProgressData>, Error> {
    Ok(progress(ctx, &[key]).await?.remove(&key))
}

pub(crate) struct Favorites {
    hook: Arc<dyn FavoriteState>,
    user: Principal,
}

impl Loader<Uuid> for Favorites {
    type Value = ();
    type Error = LoadError;

    async fn load(&self, keys: &[Uuid]) -> Result<HashMap<Uuid, ()>, LoadError> {
        let set: HashSet<Uuid> = self
            .hook
            .is_favorite(&self.user, keys)
            .await
            .map_err(load_err)?;
        Ok(set.into_iter().map(|id| (id, ())).collect())
    }
}

/// Whether the viewer has favorited the item (`false` when anonymous or
/// without a hook).
pub(crate) async fn is_favorite(ctx: &Context<'_>, item: Uuid) -> Result<bool, Error> {
    let (Some(user), Some(hook)) = (viewer(ctx), hook::<dyn FavoriteState>(ctx)) else {
        return Ok(false);
    };
    let user = user.clone();
    let l = loader(ctx, || Favorites { hook, user });
    Ok(l.load_one(item).await.map_err(|e| field_err(&e))?.is_some())
}

pub(crate) struct SubtitleLists {
    hook: Arc<dyn SubtitleTracks>,
    lib: Library,
}

impl Loader<Uuid> for SubtitleLists {
    type Value = Vec<SubtitleTrackData>;
    type Error = LoadError;

    async fn load(
        &self,
        keys: &[Uuid],
    ) -> Result<HashMap<Uuid, Vec<SubtitleTrackData>>, LoadError> {
        let rows = self.lib.files_by_id(keys).await.map_err(load_err)?;
        let files = self.lib.playables(rows).await.map_err(load_err)?;
        self.hook.tracks(&files).await.map_err(load_err)
    }
}

/// The file's subtitle tracks, embedded then external.
pub(crate) async fn subtitle_tracks(
    ctx: &Context<'_>,
    file: Uuid,
) -> Result<Vec<SubtitleTrackData>, Error> {
    let Some(hook) = hook::<dyn SubtitleTracks>(ctx) else {
        return Ok(Vec::new());
    };
    let l = loader(ctx, || SubtitleLists {
        hook,
        lib: library(ctx),
    });
    Ok(l.load_one(file)
        .await
        .map_err(|e| field_err(&e))?
        .unwrap_or_default())
}

pub(crate) struct ExternalSubtitles(Arc<dyn SubtitleTracks>);

impl Loader<Uuid> for ExternalSubtitles {
    type Value = Vec<SubtitleTrackData>;
    type Error = LoadError;

    async fn load(
        &self,
        keys: &[Uuid],
    ) -> Result<HashMap<Uuid, Vec<SubtitleTrackData>>, LoadError> {
        self.0.external(keys).await.map_err(load_err)
    }
}

/// The file's external subtitle files.
pub(crate) async fn external_subtitles(
    ctx: &Context<'_>,
    file: Uuid,
) -> Result<Vec<SubtitleTrackData>, Error> {
    let Some(hook) = hook::<dyn SubtitleTracks>(ctx) else {
        return Ok(Vec::new());
    };
    let l = loader(ctx, || ExternalSubtitles(hook));
    Ok(l.load_one(file)
        .await
        .map_err(|e| field_err(&e))?
        .unwrap_or_default())
}

/// A track's body through the hook (`None` without one).
pub(crate) async fn subtitle_content(
    ctx: &Context<'_>,
    file: Uuid,
    track: &str,
    format: &str,
) -> Result<Option<String>, Error> {
    let Some(hook) = hook::<dyn SubtitleTracks>(ctx) else {
        return Ok(None);
    };
    let file = playable(ctx, file).await?;
    Ok(hook.content(&file, track, format).await)
}

pub(crate) struct SubtitlePrefs {
    hook: Arc<dyn MediaPreferences>,
    user: Principal,
    lib: Library,
}

impl Loader<Uuid> for SubtitlePrefs {
    type Value = SubtitlePrefData;
    type Error = LoadError;

    async fn load(&self, keys: &[Uuid]) -> Result<HashMap<Uuid, SubtitlePrefData>, LoadError> {
        let rows = self.lib.files_by_id(keys).await.map_err(load_err)?;
        let files = self.lib.playables(rows).await.map_err(load_err)?;
        self.hook
            .subtitle(&self.user, &files)
            .await
            .map_err(load_err)
    }
}

/// The subtitle the viewer should get for the file (none when anonymous
/// or without a hook).
pub(crate) async fn preferred_subtitle(
    ctx: &Context<'_>,
    file: Uuid,
) -> Result<Option<SubtitlePrefData>, Error> {
    let (Some(user), Some(hook)) = (viewer(ctx), hook::<dyn MediaPreferences>(ctx)) else {
        return Ok(None);
    };
    let user = user.clone();
    let l = loader(ctx, || SubtitlePrefs {
        hook,
        user,
        lib: library(ctx),
    });
    l.load_one(file).await.map_err(|e| field_err(&e))
}

/// `MediaFile.directPlaySupported`: `true` without a device profile (or
/// without the streaming hook), else the hook's verdict.
pub(crate) async fn direct_play_supported(ctx: &Context<'_>, file: Uuid) -> Result<bool, Error> {
    let (Some(profile), Some(hook)) = (
        ctx.gql().device_profile.as_deref(),
        hook::<dyn MediaPreferences>(ctx),
    ) else {
        return Ok(true);
    };
    let file = playable(ctx, file).await?;
    Ok(hook.direct_play_supported(profile, &file))
}

/// The `settings` slice's library paths, if registered.
pub(crate) fn library_paths(ctx: &Context<'_>) -> Option<Arc<dyn LibraryPathDirectory>> {
    hook(ctx)
}

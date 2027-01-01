//! Library titles for download rows (`ListView.display_title/1`,
//! `media_item_id/1` and the episode details line), looked up through the
//! library slice's public service API.

use std::collections::{HashMap, HashSet};

use mydia_core::auth::Principal;
use mydia_http::AppState;
use uuid::Uuid;

use crate::error::DownloadsError;
use crate::model::DownloadView;
use mydia_library::entities::{episodes, media_items};

/// A download's own item and its episode.
pub(crate) type Target = (Option<Uuid>, Option<Uuid>);

/// The library items and episodes of some downloads, as one user sees them.
pub(crate) struct Titles {
    episodes: HashMap<Uuid, episodes::Model>,
    items: HashMap<Uuid, media_items::Model>,
}

impl Titles {
    pub(crate) async fn load(
        state: &AppState,
        principal: &Principal,
        targets: &[Target],
    ) -> Result<Self, DownloadsError> {
        let episode_ids: Vec<Uuid> = targets
            .iter()
            .filter_map(|target| target.1)
            .collect::<HashSet<_>>()
            .into_iter()
            .collect();
        let library = mydia_library::Library::from_state(state);
        let mut titles = Self {
            episodes: HashMap::new(),
            items: HashMap::new(),
        };
        if !episode_ids.is_empty() {
            titles.episodes = library
                .episodes_by_id(&episode_ids)
                .await
                .map_err(|e| DownloadsError::internal(e.to_string()))?;
        }
        let item_ids: Vec<Uuid> = targets
            .iter()
            .filter_map(|target| titles.item_id(*target))
            .collect::<HashSet<_>>()
            .into_iter()
            .collect();
        if !item_ids.is_empty() {
            titles.items = library
                .visible_items(principal, &item_ids)
                .await
                .map_err(|e| DownloadsError::internal(e.to_string()))?
                .into_iter()
                .map(|item| (item.id.0, item))
                .collect();
        }
        Ok(titles)
    }

    fn item_id(&self, (item, episode): Target) -> Option<Uuid> {
        item.or_else(|| {
            episode
                .and_then(|id| self.episodes.get(&id))
                .map(|episode| episode.media_item_id.0)
        })
    }

    /// The library item of a download; `None` when it is hidden from the user.
    pub(crate) fn item(&self, target: Target) -> Option<&media_items::Model> {
        self.item_id(target).and_then(|id| self.items.get(&id))
    }
}

/// Fills `media_title`, `media_type`, `library_item_id` and the episode fields
/// of `views` for the library items `principal` may see. A row whose item is
/// hidden keeps its release title and no link, so a restricted user learns
/// nothing about it.
pub(crate) async fn attach_titles(
    state: &AppState,
    principal: &Principal,
    views: &mut [DownloadView],
) -> Result<(), DownloadsError> {
    let targets: Vec<Target> = views
        .iter()
        .map(|view| (view.media_item_id, view.episode_id))
        .collect();
    let titles = Titles::load(state, principal, &targets).await?;
    for (view, target) in views.iter_mut().zip(targets) {
        let Some(item) = titles.item(target) else {
            view.library_item_id = None;
            continue;
        };
        view.library_item_id = Some(item.id.0);
        view.media_title = Some(item.title.clone());
        view.media_type = Some(item.r#type.clone());
        if let Some(episode) = view.episode_id.and_then(|id| titles.episodes.get(&id)) {
            view.episode_season = Some(episode.season_number);
            view.episode_number = Some(episode.episode_number);
            view.episode_title.clone_from(&episode.title);
        }
    }
    Ok(())
}

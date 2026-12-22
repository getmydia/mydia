//! Library titles for download rows (`ListView.display_title/1`,
//! `media_item_id/1` and the episode details line), looked up through the
//! library slice's public service API.

use std::collections::{HashMap, HashSet};

use mydia_core::auth::Principal;
use mydia_http::AppState;
use uuid::Uuid;

use crate::error::DownloadsError;
use crate::model::DownloadView;

/// Fills `media_title`, `media_type`, `library_item_id` and the episode fields
/// of `views` for the library items `principal` may see. A row whose item is
/// hidden keeps its release title and no link, so a restricted user learns
/// nothing about it.
pub(crate) async fn attach_titles(
    state: &AppState,
    principal: &Principal,
    views: &mut [DownloadView],
) -> Result<(), DownloadsError> {
    let episode_ids: Vec<Uuid> = views
        .iter()
        .filter_map(|view| view.episode_id)
        .collect::<HashSet<_>>()
        .into_iter()
        .collect();
    let library = mydia_library::Library::from_state(state);
    let episodes = if episode_ids.is_empty() {
        HashMap::new()
    } else {
        library
            .episodes_by_id(&episode_ids)
            .await
            .map_err(|e| DownloadsError::internal(e.to_string()))?
    };

    let item_of = |view: &DownloadView| {
        view.media_item_id.or_else(|| {
            view.episode_id
                .and_then(|id| episodes.get(&id))
                .map(|episode| episode.media_item_id.0)
        })
    };
    let item_ids: Vec<Uuid> = views
        .iter()
        .filter_map(item_of)
        .collect::<HashSet<_>>()
        .into_iter()
        .collect();
    if item_ids.is_empty() {
        return Ok(());
    }
    let items: HashMap<Uuid, _> = library
        .visible_items(principal, &item_ids)
        .await
        .map_err(|e| DownloadsError::internal(e.to_string()))?
        .into_iter()
        .map(|item| (item.id.0, item))
        .collect();

    for view in views {
        let Some(item) = item_of(view).and_then(|id| items.get(&id)) else {
            view.library_item_id = None;
            continue;
        };
        view.library_item_id = Some(item.id.0);
        view.media_title = Some(item.title.clone());
        view.media_type = Some(item.r#type.clone());
        if let Some(episode) = view.episode_id.and_then(|id| episodes.get(&id)) {
            view.episode_season = Some(episode.season_number);
            view.episode_number = Some(episode.episode_number);
            view.episode_title.clone_from(&episode.title);
        }
    }
    Ok(())
}

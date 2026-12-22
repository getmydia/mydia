//! The library hooks this slice provides: [`WatchState`] (progress rows)
//! and [`MediaPreferences`] (audio and subtitle choices, the device
//! profile's direct play verdict).

use std::collections::HashMap;

use async_trait::async_trait;
use mydia_core::auth::Principal;
use mydia_library::PlayableFile;
use mydia_library::hooks::{ItemKey, MediaPreferences, ProgressData, SubtitlePrefData, WatchState};
use uuid::Uuid;

use crate::compat;
use crate::playback::Playback;
use crate::prefs::Preferences;

/// Both hooks, over this slice's tables.
pub struct StreamingHooks {
    pub playback: Playback,
    pub prefs: Preferences,
}

#[async_trait]
impl WatchState for StreamingHooks {
    /// Item keys answer item-level rows only (`episode_id` NULL), so a
    /// show's id finds nothing unless such a row exists.
    async fn progress(
        &self,
        user: &Principal,
        keys: &[ItemKey],
    ) -> Result<HashMap<ItemKey, ProgressData>, String> {
        self.playback
            .progress_for(user.user_id, keys)
            .await
            .map_err(|e| e.to_string())
    }

    /// `Deletion.in_use?/2`'s progress query.
    async fn progress_by_others(
        &self,
        user_id: Uuid,
        media_item_id: Uuid,
        episode_ids: &[Uuid],
    ) -> Result<bool, String> {
        self.playback
            .has_progress_by_others(user_id, media_item_id, episode_ids)
            .await
            .map_err(|e| e.to_string())
    }
}

#[async_trait]
impl MediaPreferences for StreamingHooks {
    /// The resolved list for every item `user` may see (their choice, else
    /// the operator's list, `original` resolved, codes expanded).
    async fn audio(
        &self,
        user: &Principal,
        media_item_ids: &[Uuid],
    ) -> Result<HashMap<Uuid, Vec<String>>, String> {
        let mut out = HashMap::new();
        for item in media_item_ids {
            let list = self
                .prefs
                .resolved_audio(user, *item)
                .await
                .map_err(|e| e.to_string())?;
            out.insert(*item, list);
        }
        Ok(out)
    }

    async fn subtitle(
        &self,
        user: &Principal,
        files: &[PlayableFile],
    ) -> Result<HashMap<Uuid, SubtitlePrefData>, String> {
        let mut out = HashMap::new();
        for file in files {
            if let Some(pref) = self
                .prefs
                .subtitle_for_file(user.user_id, file)
                .await
                .map_err(|e| e.to_string())?
            {
                out.insert(file.id, pref);
            }
        }
        Ok(out)
    }

    fn direct_play_supported(&self, device_profile: &str, file: &PlayableFile) -> bool {
        compat::direct_play_supported(Some(device_profile), file)
    }
}

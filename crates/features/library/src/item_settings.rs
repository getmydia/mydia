//! The detail page's download settings: the hero column's rows (quality
//! profile, download audio, search start, target library) and the choices its
//! picker modals offer (`MediaLive.Show.PickerModals`,
//! `DownloadAudioComponents`, `AvailabilityComponents`, `LibraryComponents`).

use std::collections::HashMap;

use chrono::NaiveDate;
use mydia_core::auth::Principal;
use serde::Serialize;
use utoipa::ToSchema;
use uuid::Uuid;

use crate::entities::media_items;
use crate::hooks::LibraryPathData;
use crate::settings::{MINIMUM_AVAILABILITY, MINIMUM_AVAILABILITY_LEVELS};
use crate::{Library, LibraryError, minimum_availability};

/// Why a library was picked for an item's next download
/// (`TargetResolver.resolve/1`'s reason).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, ToSchema)]
#[serde(rename_all = "snake_case")]
#[schema(as = LibraryTargetReason)]
pub enum TargetReason {
    /// The item's own `library_path_id`.
    Explicit,
    /// Where the item's files already are.
    ExistingFiles,
    /// The default library for the item's type.
    TypeDefault,
    /// The first monitored library of a fitting type.
    FirstCompatible,
}

/// Where an item's next download lands.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, ToSchema)]
#[schema(as = LibraryTarget)]
pub struct TargetLibrary {
    pub name: String,
    pub reason: TargetReason,
}

/// When automatic search may look for a movie.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, ToSchema)]
#[schema(as = LibrarySearchStart)]
pub struct SearchStart {
    /// `announced`, `in_cinemas` or `released`: the movie's own choice, else
    /// the server's.
    pub level: String,
    /// The day it starts; `null` when no known date decides it.
    pub eligible_on: Option<NaiveDate>,
    /// Whether it may search today.
    pub available: bool,
}

/// An id and its label in a picker.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, ToSchema)]
#[schema(as = LibraryChoice)]
pub struct Choice {
    pub id: Uuid,
    pub name: String,
}

/// What the detail page's pickers offer for an item.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, ToSchema)]
#[schema(as = LibraryItemOptions)]
pub struct ItemOptions {
    /// By name.
    pub quality_profiles: Vec<Choice>,
    /// The profile an item without one follows.
    pub default_quality_profile: Option<String>,
    /// Monitored libraries of a fitting type.
    pub libraries: Vec<Choice>,
    /// The server's `media.minimum_availability`.
    pub default_minimum_availability: String,
}

pub(crate) fn allowed_types(item: &media_items::Model) -> &'static [&'static str] {
    if item.r#type == "movie" {
        &["movies", "mixed"]
    } else {
        &["series", "mixed"]
    }
}

impl Library {
    /// `MinimumAvailability.global_level/0`.
    pub(crate) fn global_minimum_availability(&self) -> String {
        self.config()
            .and_then(|c| c.typed(&MINIMUM_AVAILABILITY))
            .and_then(|v| v.as_str().map(str::to_owned))
            .unwrap_or_else(|| "released".to_owned())
    }

    /// A movie's search start; `None` for a show.
    pub(crate) fn search_start(
        &self,
        item: &media_items::Model,
        today: NaiveDate,
    ) -> Option<SearchStart> {
        if item.r#type != "movie" {
            return None;
        }
        let status =
            minimum_availability::status_for(item, &self.global_minimum_availability(), today);
        Some(SearchStart {
            level: status.level,
            eligible_on: status.eligible_on,
            available: status.available,
        })
    }

    /// Where `item`'s next download lands and why; `None` without a
    /// compatible library.
    pub(crate) async fn target_library(
        &self,
        item: &media_items::Model,
    ) -> Result<Option<TargetLibrary>, LibraryError> {
        let Some((path, reason)) = self.resolve_item_library(item).await? else {
            return Ok(None);
        };
        let name = self.library_name(&path).await?;
        Ok(Some(TargetLibrary { name, reason }))
    }

    pub(crate) async fn library_name(
        &self,
        path: &LibraryPathData,
    ) -> Result<String, LibraryError> {
        let name = match &self.paths {
            Some(hook) => hook
                .display_name(&path.id)
                .await
                .map_err(LibraryError::LibraryPaths)?,
            None => None,
        };
        Ok(name.unwrap_or_else(|| path.path.clone()))
    }

    /// `item`'s quality profile name; `None` without one.
    pub(crate) async fn quality_profile_name(
        &self,
        item: &media_items::Model,
    ) -> Result<Option<String>, LibraryError> {
        let Some(id) = item.quality_profile_id else {
            return Ok(None);
        };
        Ok(mydia_quality::profiles::profile_names(&self.db)
            .await?
            .into_iter()
            .find(|p| p.id == id.0)
            .map(|p| p.name))
    }

    /// What the pickers offer for item `id`; needs an editor who may see it.
    pub async fn item_options(&self, p: &Principal, id: Uuid) -> Result<ItemOptions, LibraryError> {
        if !p.can_edit_media() {
            return Err(LibraryError::Forbidden);
        }
        let item = self.visible_item(p, id).await?;
        let profiles = mydia_quality::profiles::profile_names(&self.db).await?;
        let default = self.default_quality_profile_id().await;
        Ok(ItemOptions {
            default_quality_profile: default
                .and_then(|id| profiles.iter().find(|p| p.id == id))
                .map(|p| p.name.clone()),
            quality_profiles: profiles
                .into_iter()
                .map(|p| Choice {
                    id: p.id,
                    name: p.name,
                })
                .collect(),
            libraries: self.candidate_libraries(&item).await?,
            default_minimum_availability: self.global_minimum_availability(),
        })
    }

    /// `MediaAddHelpers.candidate_libraries/1`, labelled.
    async fn candidate_libraries(
        &self,
        item: &media_items::Model,
    ) -> Result<Vec<Choice>, LibraryError> {
        let allowed = allowed_types(item);
        let mut out = Vec::new();
        for path in self.path_list().await? {
            // Declared libraries have no row an item could point at.
            let Ok(id) = Uuid::parse_str(&path.id) else {
                continue;
            };
            if path.monitored && allowed.contains(&path.r#type.as_str()) {
                out.push((id, path));
            }
        }
        self.label_libraries(out).await
    }

    /// `LibraryPath.display_names/1`: a name two of `paths` share gets its
    /// path.
    pub(crate) async fn label_libraries(
        &self,
        paths: Vec<(Uuid, LibraryPathData)>,
    ) -> Result<Vec<Choice>, LibraryError> {
        let mut out = Vec::with_capacity(paths.len());
        for (id, path) in paths {
            let name = self.library_name(&path).await?;
            out.push((Choice { id, name }, path.path));
        }
        let mut uses: HashMap<String, usize> = HashMap::new();
        for (choice, _) in &out {
            *uses.entry(choice.name.clone()).or_default() += 1;
        }
        Ok(out
            .into_iter()
            .map(|(mut choice, path)| {
                if uses.get(&choice.name).is_some_and(|n| *n > 1) {
                    choice.name = format!("{} ({path})", choice.name);
                }
                choice
            })
            .collect())
    }

    /// Rejects a choice `media_items` could not hold (`MediaItem.changeset/2`
    /// and its foreign keys).
    pub(crate) async fn check_download_settings(
        &self,
        quality_profile_id: Option<Uuid>,
        library_path_id: Option<Uuid>,
        minimum_availability: Option<&str>,
    ) -> Result<(), LibraryError> {
        if let Some(id) = quality_profile_id
            && !mydia_quality::profiles::quality_profile_exists(&self.db, id).await?
        {
            return Err(LibraryError::Invalid(
                "quality_profile_id does not exist".into(),
            ));
        }
        if let Some(id) = library_path_id
            && self.path_get(&id.to_string()).await?.is_none()
        {
            return Err(LibraryError::Invalid(
                "library_path_id does not exist".into(),
            ));
        }
        if let Some(level) = minimum_availability
            && !MINIMUM_AVAILABILITY_LEVELS.contains(&level)
        {
            return Err(LibraryError::Invalid(
                "minimum_availability is invalid".into(),
            ));
        }
        Ok(())
    }
}

/// `MediaItem.normalize_audio_choice/1` with its validation: `original` or a
/// known language code, stored in its canonical form. Blank follows the
/// server default.
pub(crate) fn normalize_audio_choice(choice: &str) -> Result<Option<String>, LibraryError> {
    let choice = choice.trim().to_lowercase();
    if choice.is_empty() {
        return Ok(None);
    }
    if choice == "original" {
        return Ok(Some(choice));
    }
    if !mydia_quality::languages::known(&choice) {
        return Err(LibraryError::Invalid(
            "download_audio_language is not a known language code".into(),
        ));
    }
    Ok(mydia_quality::languages::canonical(Some(&choice)))
}

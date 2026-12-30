//! `Mydia.Media.AddDefaults`: resolves the settings one add uses, per field
//! the first non-nil value winning: an explicit override, a movie's
//! franchise library, the user's preference, the instance setting, a hard
//! fallback.

use serde_json::Value;
use uuid::Uuid;

use crate::Library;
use crate::edits::NewSeasons;
use crate::hooks::UserAddPreferences;
use crate::settings::{AUTO_SEARCH_ON_ADD, DEFAULT_SEASON_MONITORING, MONITOR_BY_DEFAULT};

/// The resolved add settings.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct AddDefaults {
    pub library_path_id: Option<String>,
    pub quality_profile_id: Option<Uuid>,
    pub monitored: bool,
    pub season_monitoring: String,
    pub search_on_add: bool,
}

/// Explicit overrides and context for [`Library::resolve_add_defaults`].
#[derive(Debug, Clone, Default)]
pub struct AddDefaultsOptions {
    pub library_path_id: Option<String>,
    pub quality_profile_id: Option<Uuid>,
    pub monitored: Option<bool>,
    pub season_monitoring: Option<String>,
    pub search_on_add: Option<bool>,
    /// Layer 2 for a movie: the library most of its franchise lives in.
    pub franchise_library_id: Option<String>,
}

/// The `media_items.monitor_new_seasons` an add with `season_monitoring`
/// stores (`Add.build_media_item_attrs/3`'s mapping): `first`/`none` mean new
/// seasons arrive unmonitored. Unlike in Elixir, which stores `all` for it,
/// `future` keeps its own mode, so episodes announced later follow it too.
#[must_use]
pub fn monitor_new_seasons(season_monitoring: &str) -> &'static str {
    match season_monitoring {
        "first" | "none" => NewSeasons::None,
        "first_episode" => NewSeasons::FirstEpisode,
        "future" => NewSeasons::Future,
        _ => NewSeasons::All,
    }
    .as_str()
}

impl AddDefaults {
    /// [`monitor_new_seasons`] for these settings.
    #[must_use]
    pub fn monitor_new_seasons(&self) -> &'static str {
        monitor_new_seasons(&self.season_monitoring)
    }
}

fn kind_for(media_type: &str) -> &'static str {
    if media_type == "movie" {
        "movies"
    } else {
        "series"
    }
}

fn allowed_types(media_type: &str) -> &'static [&'static str] {
    if media_type == "movie" {
        &["movies", "mixed"]
    } else {
        &["series", "mixed"]
    }
}

fn as_bool(value: Option<Value>) -> Option<bool> {
    value.and_then(|v| v.as_bool())
}

impl Library {
    /// `AddDefaults.library_path_valid?/2`: the library path exists, is of a
    /// type this media type may be filed in (`movies`/`mixed` for a movie,
    /// `series`/`mixed` otherwise) and is not disabled. `resolve_add_defaults`
    /// runs it on every layer; callers holding an explicit id use it to drop an
    /// unusable one before it overrides the layers below.
    pub async fn library_path_valid(&self, id: &str, media_type: &str) -> bool {
        let Some(paths) = &self.paths else {
            return false;
        };
        let Ok(Some(path)) = paths.get(id).await else {
            return false;
        };
        allowed_types(media_type).contains(&path.r#type.as_str())
            && !paths.disabled(id).await.unwrap_or(true)
    }

    async fn quality_profile_exists(&self, id: Uuid) -> bool {
        if let Some(quality) = &self.quality
            && let Ok(profile) = quality.get_profile(id).await
        {
            return profile.is_some();
        }
        mydia_quality::profiles::profile_names(&self.db)
            .await
            .is_ok_and(|profiles| profiles.iter().any(|profile| profile.id == id))
    }

    pub(crate) async fn default_quality_profile_id(&self) -> Option<Uuid> {
        if let Some(quality) = &self.quality
            && let Ok(Some(profile)) = quality.get_default_profile().await
        {
            return Some(profile.id);
        }
        if let Some(config) = &self.config {
            let service = mydia_quality::QualityService::new(
                self.db.clone(),
                config.clone(),
                self.events.clone(),
                self.clock.clone(),
            );
            return service.effective_default_profile_id();
        }
        None
    }

    /// `Media.AddDefaults.resolve/3`. `user_id` reads the account's `add_*`
    /// preferences when the `AddPreferences` hook is registered.
    pub async fn resolve_add_defaults(
        &self,
        user_id: Option<Uuid>,
        media_type: &str,
        opts: AddDefaultsOptions,
    ) -> AddDefaults {
        let prefs: UserAddPreferences = match (user_id, &self.add_preferences) {
            (Some(id), Some(hook)) => hook.add_preferences(id).await.unwrap_or_else(|error| {
                tracing::warn!(%error, user_id = %id, "Could not read add preferences");
                UserAddPreferences::default()
            }),
            _ => UserAddPreferences::default(),
        };

        // Library: explicit, franchise (movie), user preference, default,
        // first candidate.
        let pref_library = if media_type == "movie" {
            prefs.movie_library_path_id.clone()
        } else {
            prefs.series_library_path_id.clone()
        };
        let default_library = match &self.paths {
            Some(paths) => paths
                .default_path(kind_for(media_type))
                .await
                .ok()
                .flatten()
                .map(|path| path.id),
            None => None,
        };
        let mut library_path_id = None;
        for candidate in [
            opts.library_path_id.clone(),
            opts.franchise_library_id.clone(),
            pref_library,
            default_library,
        ] {
            if let Some(id) = candidate
                && self.library_path_valid(&id, media_type).await
            {
                library_path_id = Some(id);
                break;
            }
        }
        if library_path_id.is_none()
            && let Some(paths) = &self.paths
            && let Ok(list) = paths.list().await
        {
            for path in list {
                if allowed_types(media_type).contains(&path.r#type.as_str())
                    && path.monitored
                    && !path.id.starts_with("runtime::")
                    && !paths.disabled(&path.id).await.unwrap_or(true)
                {
                    library_path_id = Some(path.id);
                    break;
                }
            }
        }

        // Quality profile: explicit, preference, instance default.
        let mut quality_profile_id = None;
        for candidate in [
            opts.quality_profile_id,
            prefs.quality_profile_id,
            self.default_quality_profile_id().await,
        ] {
            if let Some(id) = candidate
                && self.quality_profile_exists(id).await
            {
                quality_profile_id = Some(id);
                break;
            }
        }

        let config = self.config();
        let config_ref = config.as_deref();
        let monitored = opts
            .monitored
            .or(prefs.monitored)
            .or_else(|| as_bool(config_ref.and_then(|c| c.typed(&MONITOR_BY_DEFAULT))))
            .unwrap_or(true);
        let season_monitoring = opts
            .season_monitoring
            .or(prefs.season_monitoring)
            .or_else(|| {
                config_ref
                    .and_then(|c| c.typed(&DEFAULT_SEASON_MONITORING))
                    .and_then(|value| value.as_str().map(str::to_owned))
            })
            .unwrap_or_else(|| "all".to_owned());
        let search_on_add = opts
            .search_on_add
            .or(prefs.search_on_add)
            .or_else(|| as_bool(config_ref.and_then(|c| c.typed(&AUTO_SEARCH_ON_ADD))))
            .unwrap_or(true);

        AddDefaults {
            library_path_id,
            quality_profile_id,
            monitored,
            season_monitoring,
            search_on_add,
        }
    }
}

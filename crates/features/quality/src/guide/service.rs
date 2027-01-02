//! Reading, previewing and storing the guided quality setup.

use std::sync::Arc;

use mydia_http::AppState;
use serde::{Deserialize, Serialize};
use tokio::sync::Mutex;
use utoipa::ToSchema;
use uuid::Uuid;

use super::matching::{LibraryFile, LibraryMatch, compare};
use super::suggest::{LibrarySummary, Suggestion, suggest, summarize};
use super::{GuideAnswers, GuideResolution, GuideRules, GuideSize, size_limits};
use crate::error::QualityError;
use crate::hooks::{DefaultProfileSetting, QualityLibrary};
use crate::service::{QualityProfileInput, QualityProfileView, QualityService};
use crate::settings::QUALITY_GUIDE;

/// The name of the profile the guide makes.
const PROFILE_NAME: &str = "My quality";

/// `quality.guide`.
#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
struct StoredGuide {
    profile_id: Uuid,
    answers: GuideAnswers,
}

/// A profile as the guide shows it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[schema(as = QualityGuideProfile)]
pub struct GuideProfile {
    pub id: Uuid,
    pub name: String,
    pub description: Option<String>,
    /// Whether new titles get it.
    pub is_default: bool,
    /// Whether somebody changed it in the profile editor since. Answering the
    /// guide again replaces those changes.
    pub customized: bool,
}

/// The biggest files a size answer allows with a resolution answer.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[schema(as = QualityGuideSizeLimit)]
pub struct GuideSizeLimit {
    pub resolution: GuideResolution,
    pub size: GuideSize,
    /// `None` is no limit.
    pub movie_max_mb: Option<i64>,
    pub episode_max_mb: Option<i64>,
}

/// What the guide was last answered with.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[schema(as = QualityGuideStatus)]
pub struct GuideStatus {
    /// `None` until the guide was used, or once its profile is deleted.
    pub answers: Option<GuideAnswers>,
    /// The profile the answers made.
    pub profile: Option<GuideProfile>,
    /// The name of the default profile, whoever made it.
    pub default_profile_name: Option<String>,
    /// Movies and shows with a profile of their own other than the guide's.
    pub titles_with_other_profile: u64,
    /// What each size answer means, to show next to the question.
    pub size_limits: Vec<GuideSizeLimit>,
}

fn every_size_limit() -> Vec<GuideSizeLimit> {
    use GuideResolution::{FullHd, Hd, PreferUhd, UhdOnly};
    use GuideSize::{Balanced, High, Remux, Small};
    [Hd, FullHd, PreferUhd, UhdOnly]
        .into_iter()
        .flat_map(|resolution| {
            [Small, Balanced, High, Remux].map(|size| {
                let (_, movie_max_mb, _, episode_max_mb) = size_limits(resolution, size);
                GuideSizeLimit {
                    resolution,
                    size,
                    movie_max_mb,
                    episode_max_mb,
                }
            })
        })
        .collect()
}

/// What the guide reads off the library.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[schema(as = QualityGuideLibrary)]
pub struct GuideLibrary {
    pub summary: LibrarySummary,
    /// `None` while no file is analyzed.
    pub suggestion: Option<Suggestion>,
    /// How the library compares with the stored answers.
    pub current: Option<LibraryMatch>,
}

/// What a set of answers would do.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, ToSchema)]
#[schema(as = QualityGuidePreview)]
pub struct GuidePreview {
    pub rules: GuideRules,
    pub library: LibraryMatch,
}

/// The body that stores new answers.
#[derive(Debug, Clone, Copy, Deserialize, ToSchema)]
#[schema(as = QualityGuideUpdate)]
pub struct GuideUpdate {
    pub answers: GuideAnswers,
    /// Also drop the profile every movie and show has of its own, so the whole
    /// library follows the new default.
    #[serde(default)]
    pub apply_to_library: bool,
}

/// The guided quality setup.
pub struct QualityGuide {
    quality: QualityService,
    setting: Option<Arc<dyn DefaultProfileSetting>>,
    library: Option<Arc<dyn QualityLibrary>>,
}

fn matches_rules(profile: &QualityProfileView, rules: &GuideRules) -> bool {
    let mut scores = profile.custom_format_scores.clone();
    let mut expected = rules.custom_format_scores.clone();
    scores.sort_by(|a, b| a.format_slug.cmp(&b.format_slug));
    expected.sort_by(|a, b| a.format_slug.cmp(&b.format_slug));
    profile.upgrades_allowed == rules.upgrades_allowed
        && profile.upgrade_until_score == Some(rules.upgrade_until_score)
        && profile.min_upgrade_margin == rules.min_upgrade_margin
        && profile.grab_delay_hours == 0
        && profile.quality_standards.as_ref() == Some(&rules.quality_standards)
        && scores == expected
}

impl QualityGuide {
    pub fn from_state(state: &AppState) -> Self {
        Self {
            quality: QualityService::from_state(state),
            setting: state.services.get::<dyn DefaultProfileSetting>(),
            library: state.services.get::<dyn QualityLibrary>(),
        }
    }

    /// The stored answers with their profile, unless it was deleted.
    async fn stored(&self) -> Result<Option<(GuideAnswers, QualityProfileView)>, QualityError> {
        let config = self.quality.current_config();
        let Some(value) = config.typed(&QUALITY_GUIDE) else {
            return Ok(None);
        };
        let Some(raw) = value.as_str().map(str::trim).filter(|raw| !raw.is_empty()) else {
            return Ok(None);
        };
        let stored: StoredGuide = match serde_json::from_str(raw) {
            Ok(stored) => stored,
            Err(error) => {
                tracing::warn!(%error, "Ignoring the stored quality guide answers");
                return Ok(None);
            }
        };
        match self.quality.get_profile(stored.profile_id).await {
            Ok(profile) => Ok(Some((stored.answers, profile))),
            Err(QualityError::ProfileNotFound) => Ok(None),
            Err(error) => Err(error),
        }
    }

    async fn files(&self) -> Result<Vec<LibraryFile>, QualityError> {
        match &self.library {
            Some(library) => library.files().await.map_err(QualityError::GuideHook),
            None => Ok(Vec::new()),
        }
    }

    pub async fn status(&self) -> Result<GuideStatus, QualityError> {
        let stored = self.stored().await?;
        let default_profile_name = match self.quality.default_profile_id() {
            Some(id) => match self.quality.get_profile(id).await {
                Ok(profile) => Some(profile.name),
                Err(QualityError::ProfileNotFound) => None,
                Err(error) => return Err(error),
            },
            None => None,
        };
        let profile_id = stored.as_ref().map(|(_, profile)| profile.id);
        let titles_with_other_profile = match &self.library {
            Some(library) => library
                .titles_with_other_profile(profile_id)
                .await
                .map_err(QualityError::GuideHook)?,
            None => 0,
        };
        Ok(GuideStatus {
            answers: stored.as_ref().map(|(answers, _)| *answers),
            profile: stored.map(|(answers, profile)| GuideProfile {
                customized: !matches_rules(&profile, &answers.build()),
                id: profile.id,
                name: profile.name,
                description: profile.description,
                is_default: profile.is_default,
            }),
            default_profile_name,
            titles_with_other_profile,
            size_limits: every_size_limit(),
        })
    }

    pub async fn library(&self) -> Result<GuideLibrary, QualityError> {
        let stored = self
            .stored()
            .await?
            .map(|(answers, profile)| (answers, profile.id));
        let files = self.files().await?;
        // Scoring tens of thousands of files is too long for an async worker.
        blocking(move || GuideLibrary {
            summary: summarize(&files),
            suggestion: suggest(&files),
            current: stored.map(|(answers, profile)| {
                compare(answers, &answers.build(), &files, Some(profile))
            }),
        })
        .await
    }

    pub async fn preview(&self, answers: GuideAnswers) -> Result<GuidePreview, QualityError> {
        let made_before = self.stored().await?.map(|(_, profile)| profile.id);
        let files = self.files().await?;
        blocking(move || {
            let rules = answers.build();
            GuidePreview {
                library: compare(answers, &rules, &files, made_before),
                rules,
            }
        })
        .await
    }

    /// Makes the profile of `update.answers` and uses it for new titles. A
    /// profile the guide made before is changed in place, so titles that have
    /// it follow. Everything is stored, or nothing is.
    pub async fn save(&self, update: GuideUpdate) -> Result<GuideStatus, QualityError> {
        // Two first saves at once would each make a profile.
        static SAVING: Mutex<()> = Mutex::const_new(());
        let _saving = SAVING.lock().await;

        let setting = self
            .setting
            .as_ref()
            .ok_or_else(|| QualityError::GuideHook("settings are unavailable".to_owned()))?;
        let answers = update.answers.normalized();
        let rules = answers.build();
        let made_before = self.stored().await?.map(|(_, profile)| profile.id);
        let input = QualityProfileInput {
            name: self.free_name().await?,
            description: Some(rules.description),
            upgrades_allowed: Some(rules.upgrades_allowed),
            upgrade_until_score: Some(rules.upgrade_until_score),
            min_upgrade_margin: Some(rules.min_upgrade_margin),
            grab_delay_hours: Some(0),
            quality_standards: rules.quality_standards,
        };
        let library = self.library.as_ref().filter(|_| update.apply_to_library);

        let txn = self.quality.begin_write().await?;
        let written: Result<(), QualityError> = async {
            let profile_id = self
                .quality
                .write_profile(&txn, made_before, input, rules.custom_format_scores)
                .await?;
            let stored = serde_json::to_string(&StoredGuide {
                profile_id,
                answers,
            })
            .map_err(|error| QualityError::GuideHook(error.to_string()))?;
            setting
                .store_guide(&txn, profile_id, &stored)
                .await
                .map_err(QualityError::GuideHook)?;
            if let Some(library) = library {
                library
                    .follow_default_profile(&txn)
                    .await
                    .map_err(QualityError::GuideHook)?;
            }
            Ok(())
        }
        .await;
        if let Err(error) = written {
            let _ = txn.rollback().await;
            return Err(error);
        }
        txn.commit().await?;
        setting
            .guide_stored()
            .await
            .map_err(QualityError::GuideHook)?;
        self.quality.announce_change();
        self.status().await
    }

    async fn free_name(&self) -> Result<String, QualityError> {
        let taken: Vec<String> = self
            .quality
            .list_profiles()
            .await?
            .into_iter()
            .map(|profile| profile.name)
            .collect();
        let mut name = PROFILE_NAME.to_owned();
        let mut number = 2;
        while taken.contains(&name) {
            name = format!("{PROFILE_NAME} {number}");
            number += 1;
        }
        Ok(name)
    }
}

async fn blocking<T: Send + 'static>(
    work: impl FnOnce() -> T + Send + 'static,
) -> Result<T, QualityError> {
    tokio::task::spawn_blocking(work)
        .await
        .map_err(|error| QualityError::GuideHook(error.to_string()))
}

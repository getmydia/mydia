//! The `quality` feature slice. See `AGENTS.md` for what it owns.

mod api;
pub mod attrs;
pub mod comparator;
pub mod custom_formats;
pub mod entities;
mod error;
pub mod guide;
pub mod hooks;
pub mod languages;
pub mod parser;
#[expect(
    unsafe_code,
    reason = "pcre.rs is a thin wrapper over pcre2-sys: the PCRE2 code, match context and match \
              data pointers are owned and freed by the wrapper"
)]
mod pcre;
pub mod presets;
pub mod profiles;
mod service;
pub mod settings;
pub mod sources;
pub mod standards;
mod transfer;

pub use attrs::{
    CanonicalAttrs, HdrBase, HdrInfo, MediaFileInput, MediaType, VALID_HDR_FORMATS,
    canonical_resolution, canonical_source, canonical_video_codec, from_media_file, from_quality,
};
pub use comparator::{
    ComparatorProfile, UpgradeOptions, UpgradeReason, UpgradeVerdict, check_upgrade, clears_margin,
    is_below_cutoff, is_better_file, profile_limit_violation, score_file,
    score_file_with_breakdown,
};
pub use custom_formats::{
    BUILTIN_FORMATS, BuiltinFormat, CompiledFormat, CustomFormatScoreResult, MAX_PATTERN_LENGTH,
    MAX_PATTERNS, MatchedFormatDetail, PatternMatchStatus, PatternTestResult, SCORE_LIMIT,
    compile_pattern, compile_patterns, is_builtin_slug, score_title, slugify, test_patterns,
    validate_patterns,
};
pub use error::QualityError;
pub use languages::{
    AudioLanguagePolicy, FileLanguages, LanguageComparison, LanguagePolicySource, ReleaseLanguages,
    canonical, compare_languages, detect_file_languages, equivalents, equivalents_opt, gap, known,
    matches, none_preferred,
};
pub use parser::{
    ASSUMED_RESOLUTION, ParsedQuality, effective_resolution, parse_release_quality, quality_score,
};
pub use presets::{DefaultProfileSpec, SEEDED_DEFAULT_PROFILE_NAME, default_profiles};
pub use service::{
    CustomFormatInput, CustomFormatPatch, CustomFormatView, CustomFormatsChanged,
    ParsedQualitySummary, ProfileFormatScore, QualityDirectory, QualityProfileInput,
    QualityProfilePatch, QualityProfileUsage, QualityProfileView, QualityProfilesChanged,
    QualityService, ScoreReleaseRequest, ScoreReleaseResponse,
};
pub use standards::{
    ComponentScores, FREELEECH_VALUES, QualityScoreResult, QualityStandards, VALID_AUDIO_CHANNELS,
    VALID_AUDIO_CODECS, VALID_RESOLUTIONS, VALID_VIDEO_CODECS, is_above_resolution,
    is_below_resolution, is_within_resolution_range, score_media_file,
};

pub use transfer::{PresetCategory, PresetProfile, QualityPreset, quality_presets};

use std::sync::Arc;

use axum::Router;
use mydia_config::SettingDef;
use mydia_http::services::ServicesBuilder;
use mydia_http::{AppState, BoxedFuture, Feature, ProvideCtx};
use utoipa::OpenApi as _;

use crate::hooks::DefaultProfileSetting;

/// The `quality` slice, mounted at `/api/v1/quality`.
#[derive(Debug, Default, Clone, Copy)]
pub struct QualityFeature;

impl Feature for QualityFeature {
    fn name(&self) -> &'static str {
        "quality"
    }

    fn routes(&self) -> Router<AppState> {
        api::routes()
    }

    fn openapi(&self) -> utoipa::openapi::OpenApi {
        api::Doc::openapi()
    }

    fn settings(&self) -> Vec<SettingDef> {
        settings::defs()
    }

    fn provide(&self, ctx: &ProvideCtx, services: &mut ServicesBuilder) -> Result<(), String> {
        let svc = Arc::new(QualityService::new(
            ctx.db.clone(),
            ctx.config.clone(),
            ctx.events.clone(),
            ctx.clock.clone(),
        ));
        let directory: Arc<dyn QualityDirectory> = svc.clone();
        services.insert::<QualityService>(svc)?;
        services.insert::<dyn QualityDirectory>(directory)
    }

    fn after_start(&self, state: &AppState) -> BoxedFuture {
        let svc = QualityService::from_state(state);
        let state = state.clone();
        Box::pin(async move {
            if let Err(error) = svc.ensure_default_profiles().await {
                tracing::error!(%error, "Failed to seed default quality profiles");
                return;
            }
            let Some(hook) = state.services.get::<dyn DefaultProfileSetting>() else {
                return;
            };
            match svc.seeded_default_profile_id().await {
                Ok(Some(profile_id)) => {
                    if let Err(error) = hook.seed_default_profile_if_absent(profile_id).await {
                        tracing::warn!(
                            %error,
                            "Failed to seed the default quality profile \"Any\""
                        );
                    }
                }
                Ok(None) => {}
                Err(error) => {
                    tracing::warn!(%error, "Failed to find the seeded default quality profile");
                }
            }
        })
    }
}

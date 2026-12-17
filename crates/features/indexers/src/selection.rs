//! Shared automatic-search selection pipeline used by both `MovieSearch` and
//! `TVShowSearch`: resolve the media item's quality profile and custom formats,
//! build `RankingOptions` (profile limits, preferred resolutions, identity
//! target, audio policy, tags), rank, then apply the profile's grab delay.

use chrono::{DateTime, Utc};
use mydia_config::SettingKind;
use mydia_http::AppState;
use mydia_library::api_items::ApiItem;
use mydia_quality::custom_formats::CompiledFormat;
use mydia_quality::{
    AudioLanguagePolicy, LanguagePolicySource, MediaType, QualityDirectory, QualityProfileView,
};
use serde_json::{Map, Value};

use crate::grab_delay::{self, GrabDecision};
use crate::model::SearchResult;
use crate::ranking::{RankedResult, RankingOptions, RankingOptionsInput, rank_all};
use crate::release_identity::ReleaseIdentityTarget;

/// Resolves `QualityProfileResolver.resolve/1` plus the profile's compiled
/// custom formats through the quality slice's public service API.
///
/// A media item with no profile of its own falls back to the instance default;
/// a missing quality directory (only in isolated tests) means no profile and
/// a logged warning, matching the resolver's no-default warning.
pub async fn resolve_quality_context(
    state: &AppState,
    media_item: &ApiItem,
) -> (Option<QualityProfileView>, Vec<CompiledFormat>) {
    let Some(directory) = state.services.get::<dyn QualityDirectory>() else {
        tracing::warn!(
            media_item_id = %media_item.id,
            "QualityDirectory is not registered; searching with no size or resolution bounds"
        );
        return (None, Vec::new());
    };
    let item_profile = match media_item.quality_profile_id {
        Some(id) => match directory.get_profile(id).await {
            Ok(profile) => profile,
            Err(error) => {
                tracing::warn!(%error, "Could not load media item's quality profile");
                None
            }
        },
        None => None,
    };
    let profile = match item_profile {
        Some(profile) => Some(profile),
        None => match directory.get_default_profile().await {
            Ok(profile) => {
                if let Some(found) = &profile {
                    tracing::info!(
                        media_item_id = %media_item.id,
                        quality_profile = %found.name,
                        "Media item has no quality profile, ranking against the instance default"
                    );
                } else {
                    tracing::warn!(
                        media_item_id = %media_item.id,
                        "Media item has no quality profile and no instance default is configured, searching with no size or resolution bounds"
                    );
                }
                profile
            }
            Err(error) => {
                tracing::warn!(%error, "Could not load the default quality profile");
                None
            }
        },
    };
    let formats = match &profile {
        Some(profile) => match directory.resolve_formats_for_profile(profile.id).await {
            Ok(formats) => formats,
            Err(error) => {
                tracing::warn!(%error, "Could not resolve custom formats for quality profile");
                Vec::new()
            }
        },
        None => Vec::new(),
    };
    (profile, formats)
}

/// `AudioLanguagePolicy.effective/1`'s server fallback: reads
/// `downloads.audio_language` from the layered runtime config. The media
/// item's own `download_audio_language` override is not exposed through the
/// Library API's `ApiItem` yet.
///
/// SIMPLIFIED(indexers): only the server
/// default applies; a show's own download audio choice needs
/// `media_items.download_audio_language` on `ApiItem`.
pub fn server_audio_policy(state: &AppState) -> AudioLanguagePolicy {
    let config = state.config.current();
    let choice = config
        .resolve(
            "downloads.audio_language",
            &SettingKind::String,
            &["DOWNLOAD_AUDIO_LANGUAGE"],
        )
        .value
        .and_then(|value| value.as_str().map(str::to_owned))
        .filter(|value| !value.trim().is_empty())
        .unwrap_or_else(|| "original".to_owned());
    let expanded = AudioLanguagePolicy::expand(Some(choice.as_str()));
    // The original language comes from the item's metadata, which `ApiItem`
    // does not expose; `original` with no known language resolves to nothing.
    AudioLanguagePolicy::new(expanded, LanguagePolicySource::Server, None)
}

/// The `audio_preference` / `audio_preference_source` fields
/// `RankingOptions.audio_event_fields/1` adds to search events.
pub fn audio_event_fields(opts: &RankingOptions) -> Map<String, Value> {
    let mut fields = Map::new();
    if let Some(policy) = &opts.audio_policy {
        let source = match policy.source {
            LanguagePolicySource::Show => "show",
            LanguagePolicySource::Server => "server",
        };
        fields.insert(
            "audio_preference".to_owned(),
            serde_json::json!(policy.languages),
        );
        fields.insert(
            "audio_preference_source".to_owned(),
            serde_json::json!(source),
        );
    }
    fields
}

/// `RankingOptions.build/1` wired to the live services and config, shared by
/// the movie and TV search jobs.
pub struct ItemRankingInput<'a> {
    pub state: &'a AppState,
    pub media_item: &'a ApiItem,
    pub media_type: MediaType,
    pub search_query: String,
    pub min_seeders: i64,
    pub size_range: Option<(Option<i64>, Option<i64>)>,
    pub expected_season: Option<u32>,
    pub expected_episode: Option<u32>,
    pub episode_count: Option<u32>,
    pub blocked_tags: Vec<String>,
    pub preferred_tags: Vec<String>,
}

/// Builds the ranking options for an automatic search of `media_item`.
pub async fn build_ranking_options(input: ItemRankingInput<'_>) -> RankingOptions {
    let (profile, custom_formats) = resolve_quality_context(input.state, input.media_item).await;
    let audio_policy = server_audio_policy(input.state);
    let identity_target = Some(ReleaseIdentityTarget::from_item(input.media_item));
    RankingOptions::from_input(RankingOptionsInput {
        quality_profile: profile,
        custom_formats,
        audio_policy: Some(audio_policy),
        media_type: input.media_type,
        min_seeders: Some(input.min_seeders),
        size_range: input.size_range,
        search_query: Some(input.search_query),
        identity_target,
        expected_season: input.expected_season,
        expected_episode: input.expected_episode,
        blocked_tags: input.blocked_tags,
        preferred_tags: input.preferred_tags,
        episode_count: input.episode_count,
    })
}

/// The shared selection step: rank the candidates and apply grab delay.
pub fn select_release(
    candidates: Vec<SearchResult>,
    opts: &RankingOptions,
    now: DateTime<Utc>,
    bypass_delay: bool,
) -> (GrabDecision, Vec<RankedResult>) {
    let ranked = rank_all(candidates, opts);
    let decision = grab_delay::select(ranked.clone(), opts, now, bypass_delay);
    (decision, ranked)
}

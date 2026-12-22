//! Shared automatic-search selection pipeline used by both `MovieSearch` and
//! `TVShowSearch`: resolve the media item's quality profile and custom formats,
//! build `RankingOptions` (profile limits, preferred resolutions, identity
//! target, audio policy, tags), rank, then apply the profile's grab delay.

use chrono::{DateTime, Utc};
use mydia_config::SettingKind;
use mydia_core::auth::{AuthMethod, Principal, Restrictions, Role};
use mydia_http::AppState;
use mydia_library::Library;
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

/// `downloads.audio_language` from the layered runtime config
/// (`AudioLanguagePolicy.server_language/0`).
pub fn server_language(state: &AppState) -> String {
    let config = state.config.current();
    config
        .resolve(
            "downloads.audio_language",
            &SettingKind::String,
            &["DOWNLOAD_AUDIO_LANGUAGE"],
        )
        .value
        .and_then(|value| value.as_str().map(str::to_owned))
        .filter(|value| !value.trim().is_empty())
        .unwrap_or_else(|| "original".to_owned())
}

/// `AudioLanguagePolicy.effective/1`: the item's own download audio choice
/// when set, otherwise the server's, resolved against its original language.
pub fn audio_policy(
    state: &AppState,
    download_audio_language: Option<&str>,
    original_language: Option<&str>,
) -> AudioLanguagePolicy {
    let (choice, source) = match download_audio_language {
        Some(choice) => (choice.to_owned(), LanguagePolicySource::Show),
        None => (server_language(state), LanguagePolicySource::Server),
    };
    AudioLanguagePolicy::new(
        AudioLanguagePolicy::expand(Some(choice.as_str())),
        source,
        original_language,
    )
}

/// `AudioLanguagePolicy.effective/1`'s server fallback with a known original
/// language.
pub fn server_audio_policy(
    state: &AppState,
    original_language: Option<&str>,
) -> AudioLanguagePolicy {
    audio_policy(state, None, original_language)
}

fn system_admin() -> Principal {
    Principal::new(
        uuid::Uuid::nil(),
        Role::Admin,
        Restrictions::default(),
        None,
        AuthMethod::LibraryEnvKey,
    )
}

/// Reads the item's metadata original language and its
/// `download_audio_language` override, which `ApiItem` does not carry.
async fn item_audio_settings(
    state: &AppState,
    media_item: &ApiItem,
) -> (Option<String>, Option<String>) {
    let library = Library::from_state(state);
    match library.item_for(&system_admin(), media_item.id).await {
        Ok(row) => (
            original_language_from_metadata(row.metadata.as_deref()),
            row.download_audio_language,
        ),
        Err(error) => {
            tracing::warn!(
                media_item_id = %media_item.id,
                %error,
                "Could not read media item audio-language settings"
            );
            (None, None)
        }
    }
}

fn original_language_from_metadata(metadata: Option<&str>) -> Option<String> {
    let value: Value = serde_json::from_str(metadata?).ok()?;
    value
        .get("original_language")
        .and_then(Value::as_str)
        .filter(|language| !language.is_empty())
        .map(str::to_owned)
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
    let (original_language, download_audio_language) =
        item_audio_settings(input.state, input.media_item).await;
    let audio_policy = audio_policy(
        input.state,
        download_audio_language.as_deref(),
        original_language.as_deref(),
    );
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

/// Inputs for the manual-search ranking options
/// (`MydiaWeb.MediaLive.Show.SearchHelpers.build_manual_ranking_opts/1`).
pub struct ManualRankingInput<'a> {
    pub state: &'a AppState,
    /// `None` for a generic search with no media item context.
    pub media_item: Option<&'a ApiItem>,
    pub media_type: MediaType,
    pub search_query: Option<String>,
    pub min_seeders: i64,
    pub expected_season: Option<u32>,
    pub expected_episode: Option<u32>,
    /// Only a season search sizes packs per episode
    /// (`manual_episode_count/2`).
    pub episode_count: Option<u32>,
}

/// `SearchHelpers.build_manual_ranking_opts/1` plus its dialog sort's
/// intentional opt-outs: profile limits and identity removal stay off, so
/// every release remains listed (violators below the rest, with
/// `breakdown.limit_violation` set). A media item still threads its profile,
/// custom formats, audio policy and identity target through for scoring.
pub async fn build_manual_ranking_options(input: ManualRankingInput<'_>) -> RankingOptions {
    let mut opts = match input.media_item {
        Some(media_item) => {
            build_ranking_options(ItemRankingInput {
                state: input.state,
                media_item,
                media_type: input.media_type,
                search_query: input.search_query.clone().unwrap_or_default(),
                min_seeders: input.min_seeders,
                size_range: None,
                expected_season: input.expected_season,
                expected_episode: input.expected_episode,
                episode_count: input.episode_count,
                blocked_tags: Vec::new(),
                preferred_tags: Vec::new(),
            })
            .await
        }
        None => RankingOptions::from_input(RankingOptionsInput {
            media_type: input.media_type,
            min_seeders: Some(input.min_seeders),
            search_query: input.search_query,
            expected_season: input.expected_season,
            expected_episode: input.expected_episode,
            episode_count: input.episode_count,
            ..RankingOptionsInput::default()
        }),
    };
    opts.apply_profile_limits = false;
    opts.apply_identity_removal = false;
    opts
}

//! A viewer's per-show (or per-film) audio language and subtitle choices
//! (`Mydia.Streaming.AudioPreferences`, `SubtitlePreferences`) and what
//! they resolve to (`AudioTrackSelector.resolved_languages/2`,
//! `SubtitlePreferences.resolve/2`).
//!
//! A choice is stored against the media item: the movie, or for an episode
//! file its show, so a choice made on one episode holds for the rest.

use std::collections::BTreeMap;
use std::sync::Arc;

use mydia_config::ConfigHandle;
use mydia_core::auth::Principal;
use mydia_core::clock::Clock;
use mydia_db::Db;
use mydia_db::types::{DbUuid, UtcSeconds};
use mydia_events::EventBus;
use mydia_http::AppState;
use mydia_library::hooks::{SubtitleMode, SubtitlePrefData};
use mydia_library::{Library, PlayableFile};
use mydia_subtitles::Subtitles;
use sea_orm::sea_query::OnConflict;
use sea_orm::{ActiveValue::Set, ColumnTrait as _, EntityTrait as _, QueryFilter as _};
use serde_json::Value;
use uuid::Uuid;

use crate::entities::{audio_language_preferences as audio, subtitle_language_preferences as subs};
use crate::hls::audio::{configured, equivalents, matches};
use crate::playback::PlaybackError;
use crate::settings;

/// A subtitle choice to store (`SubtitleLanguagePreference.changeset/2`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SubtitleChoice {
    pub mode: SubtitleMode,
    pub language: Option<String>,
    pub forced: bool,
    pub hearing_impaired: bool,
    pub track_title: Option<String>,
}

/// Ecto's `empty_values`: a blank string casts to nil.
fn cast(value: Option<&str>) -> Option<String> {
    value.filter(|v| !v.trim().is_empty()).map(str::to_owned)
}

fn invalid(field: &'static str, msg: &str) -> PlaybackError {
    PlaybackError::Invalid(BTreeMap::from([(field, vec![msg.to_owned()])]))
}

/// `validate_length(:language, min: 2, max: 16)`.
fn check_language(language: Option<&str>) -> Result<(), PlaybackError> {
    match language.map(|l| l.chars().count()) {
        Some(n) if n < 2 => Err(invalid("language", "should be at least 2 character(s)")),
        Some(n) if n > 16 => Err(invalid("language", "should be at most 16 character(s)")),
        _ => Ok(()),
    }
}

/// `LanguageCode.original_language_from/1` over an item's stored metadata.
fn original_language(metadata: Option<&str>) -> Option<String> {
    let Ok(Value::Object(map)) = serde_json::from_str::<Value>(metadata?) else {
        return None;
    };
    map.get("original_language")
        .and_then(Value::as_str)
        .filter(|l| !l.is_empty())
        .map(str::to_owned)
}

/// `AudioTrackSelector.resolved_languages/2`: the list a client hands its
/// own player. Empty when `prefer_default` is set. Otherwise the per-show
/// choice, else the operator's list, with `original` resolved against the
/// item, blanks dropped, and every code expanded to its equivalents
/// (`ja` goes out as `ja, jpn`).
pub fn resolved_languages(
    configured: &[String],
    prefer_default: bool,
    show: &[String],
    original: Option<&str>,
) -> Vec<String> {
    if prefer_default {
        return Vec::new();
    }
    let preferences = if show.is_empty() { configured } else { show };
    let mut expanded: Vec<String> = Vec::new();
    for code in preferences {
        let code = if code == "original" {
            original.map(str::trim)
        } else {
            Some(code.trim())
        };
        if let Some(code) = code.filter(|c| !c.is_empty())
            && !expanded.iter().any(|e| e == code)
        {
            expanded.push(code.to_owned());
        }
    }
    let mut out: Vec<String> = Vec::new();
    for code in expanded.iter().flat_map(|c| equivalents(c)) {
        if !out.contains(&code) {
            out.push(code);
        }
    }
    out
}

/// The preferences service. Cheap to clone.
#[derive(Clone)]
pub struct Preferences {
    db: Db,
    config: ConfigHandle,
    clock: Arc<dyn Clock>,
    library: Library,
}

impl Preferences {
    pub fn new(db: Db, config: ConfigHandle, clock: Arc<dyn Clock>, events: EventBus) -> Self {
        let library = Library::new(db.clone(), clock.clone(), events);
        Self {
            db,
            config,
            clock,
            library,
        }
    }

    pub fn from_state(state: &AppState) -> Self {
        Self::new(
            state.db.clone(),
            state.config.clone(),
            state.clock.clone(),
            state.events.clone(),
        )
    }

    /// `AudioPreferences.media_item_id_of/1`: the file's item, or its
    /// episode's show.
    pub async fn item_of(&self, file: &PlayableFile) -> Result<Option<Uuid>, PlaybackError> {
        if let Some(item) = file.media_item_id {
            return Ok(Some(item));
        }
        let Some(episode) = file.episode_id else {
            return Ok(None);
        };
        Ok(self
            .library
            .episodes_by_id(&[episode])
            .await?
            .remove(&episode)
            .map(|e| e.media_item_id.0))
    }

    /// The language `user` chose for `item`, if any.
    pub async fn audio_language(
        &self,
        user: Uuid,
        item: Uuid,
    ) -> Result<Option<String>, PlaybackError> {
        Ok(audio::Entity::find()
            .filter(audio::Column::UserId.eq(DbUuid(user)))
            .filter(audio::Column::MediaItemId.eq(DbUuid(item)))
            .one(self.db.conn())
            .await?
            .map(|r| r.language))
    }

    /// Remembers `language` for `user` and `item` (upsert), or forgets the
    /// choice for `None`. Returns the stored language.
    pub async fn set_audio_language(
        &self,
        user: Uuid,
        item: Uuid,
        language: Option<&str>,
    ) -> Result<Option<String>, PlaybackError> {
        let Some(language) = language else {
            audio::Entity::delete_many()
                .filter(audio::Column::UserId.eq(DbUuid(user)))
                .filter(audio::Column::MediaItemId.eq(DbUuid(item)))
                .exec(self.db.conn())
                .await?;
            return Ok(None);
        };
        let Some(language) = cast(Some(language)) else {
            return Err(invalid("language", "can't be blank"));
        };
        check_language(Some(&language))?;
        let now = UtcSeconds::new(self.clock.now());
        audio::Entity::insert(audio::ActiveModel {
            id: Set(DbUuid(Uuid::new_v4())),
            user_id: Set(DbUuid(user)),
            media_item_id: Set(DbUuid(item)),
            language: Set(language.clone()),
            inserted_at: Set(now),
            updated_at: Set(now),
        })
        .on_conflict(
            OnConflict::columns([audio::Column::UserId, audio::Column::MediaItemId])
                .update_columns([audio::Column::Language, audio::Column::UpdatedAt])
                .to_owned(),
        )
        .exec_without_returning(self.db.conn())
        .await?;
        Ok(Some(language))
    }

    /// The resolved audio list for `item` as `p` sees it (their choice,
    /// else the operator's list, `original` from the item's metadata).
    pub async fn resolved_audio(
        &self,
        p: &Principal,
        item: Uuid,
    ) -> Result<Vec<String>, PlaybackError> {
        let show: Vec<String> = self
            .audio_language(p.user_id, item)
            .await?
            .into_iter()
            .collect();
        let original = self
            .library
            .visible_items(p, &[item])
            .await?
            .into_iter()
            .next()
            .and_then(|m| original_language(m.metadata.as_deref()));
        let (list, prefer_default) = configured(&self.config.current());
        Ok(resolved_languages(
            &list,
            prefer_default,
            &show,
            original.as_deref(),
        ))
    }

    /// The resolved audio list for a file (`[]` when it belongs to no item
    /// and the operator's list has nothing but `original`).
    pub async fn audio_for_file(
        &self,
        p: &Principal,
        file: &PlayableFile,
    ) -> Result<Vec<String>, PlaybackError> {
        if let Some(item) = self.item_of(file).await? {
            self.resolved_audio(p, item).await
        } else {
            let (list, prefer_default) = configured(&self.config.current());
            Ok(resolved_languages(&list, prefer_default, &[], None))
        }
    }

    /// Stores `choice` for `user` and `item` (upsert), after the
    /// changeset's checks.
    pub async fn set_subtitle(
        &self,
        user: Uuid,
        item: Uuid,
        choice: &SubtitleChoice,
    ) -> Result<(), PlaybackError> {
        let language = cast(choice.language.as_deref());
        let title = cast(choice.track_title.as_deref());
        match choice.mode {
            SubtitleMode::Track if language.is_none() => {
                return Err(invalid("language", "can't be blank"));
            }
            SubtitleMode::Off if language.is_some() => {
                return Err(invalid("language", "must be blank when subtitles are off"));
            }
            _ => {}
        }
        check_language(language.as_deref())?;
        if title.as_ref().is_some_and(|t| t.chars().count() > 255) {
            return Err(invalid("track_title", "should be at most 255 character(s)"));
        }
        let now = UtcSeconds::new(self.clock.now());
        let mode = match choice.mode {
            SubtitleMode::Off => "off",
            SubtitleMode::Track => "track",
        };
        subs::Entity::insert(subs::ActiveModel {
            id: Set(DbUuid(Uuid::new_v4())),
            user_id: Set(DbUuid(user)),
            media_item_id: Set(DbUuid(item)),
            mode: Set(mode.to_owned()),
            language: Set(language),
            forced: Set(choice.forced),
            hearing_impaired: Set(choice.hearing_impaired),
            track_title: Set(title),
            inserted_at: Set(now),
            updated_at: Set(now),
        })
        .on_conflict(
            OnConflict::columns([subs::Column::UserId, subs::Column::MediaItemId])
                .update_columns([
                    subs::Column::Mode,
                    subs::Column::Language,
                    subs::Column::Forced,
                    subs::Column::HearingImpaired,
                    subs::Column::TrackTitle,
                    subs::Column::UpdatedAt,
                ])
                .to_owned(),
        )
        .exec_without_returning(self.db.conn())
        .await?;
        Ok(())
    }

    /// `SubtitlePreferences.resolve/2`: `user`'s stored choice for the
    /// file's item, else the first `streaming.subtitle_language` entry the
    /// file has a track for. `None` for a file of no item.
    pub async fn subtitle_for_file(
        &self,
        user: Uuid,
        file: &PlayableFile,
    ) -> Result<Option<SubtitlePrefData>, PlaybackError> {
        let Some(item) = self.item_of(file).await? else {
            return Ok(None);
        };
        let stored = subs::Entity::find()
            .filter(subs::Column::UserId.eq(DbUuid(user)))
            .filter(subs::Column::MediaItemId.eq(DbUuid(item)))
            .one(self.db.conn())
            .await?;
        match stored {
            Some(row) if row.mode == "off" => Ok(Some(off())),
            Some(row) if row.mode == "track" => Ok(Some(SubtitlePrefData {
                mode: SubtitleMode::Track,
                language: row.language,
                forced: row.forced,
                hearing_impaired: row.hearing_impaired,
                track_title: row.track_title,
            })),
            _ => Ok(self.operator_default(file).await),
        }
    }

    async fn operator_default(&self, file: &PlayableFile) -> Option<SubtitlePrefData> {
        let wanted: Vec<String> = match self.config.current().typed(&settings::SUBTITLE_LANGUAGE) {
            Some(Value::Array(items)) => items
                .into_iter()
                .filter_map(|v| v.as_str().map(str::to_owned))
                .collect(),
            _ => Vec::new(),
        };
        if wanted.is_empty() {
            return None;
        }
        let tracks = Subtitles::new(self.db.clone()).tracks(file).await;
        let language = wanted
            .into_iter()
            .find(|l| tracks.iter().any(|t| matches(l, Some(&t.language))))?;
        Some(SubtitlePrefData {
            mode: SubtitleMode::Track,
            language: Some(language),
            forced: false,
            hearing_impaired: false,
            track_title: None,
        })
    }
}

/// An explicit off, completed with the empty descriptor fields.
fn off() -> SubtitlePrefData {
    SubtitlePrefData {
        mode: SubtitleMode::Off,
        language: None,
        forced: false,
        hearing_impaired: false,
        track_title: None,
    }
}

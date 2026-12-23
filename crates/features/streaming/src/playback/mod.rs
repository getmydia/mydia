//! Playback progress and watch state (Elixir `Mydia.Playback`): progress
//! writes with the 90 % auto-mark, the watched/unwatched marks, the
//! Continue Watching rail (`OnDeck`) and its dismissals, and the
//! `playback.*` activity records.
//!
//! - `progress`: rows, writes and marks of one movie or episode, and the
//!   activity they publish.
//! - `marks`: whole seasons and "up to here".
//! - `on_deck`: Continue Watching, dismissals, watched items.
//! - `pages`: keyset pages of progress rows and watch history for plugins.
//! - `api`: the legacy REST `/api/v1/playback/{movie,episode}/{id}`.
//!
//! The service reads only this slice's tables; episodes, shows and files
//! come through [`Library`].

pub(crate) mod api;
pub mod marks;
pub mod on_deck;
pub mod pages;
pub mod progress;

use std::collections::BTreeMap;
use std::sync::Arc;

use mydia_core::clock::Clock;
use mydia_core::error::{Classify, ErrorKind};
use mydia_db::{Db, DbError};
use mydia_events::EventBus;
use mydia_http::AppState;
use mydia_library::{Library, LibraryError};

pub use on_deck::{OnDeckEntry, OnDeckItem, OnDeckState};
pub use pages::PlaybackPageRow;
pub use progress::{Attr, publish_started, to_data};

/// Errors from the [`Playback`] service.
#[derive(Debug, thiserror::Error)]
pub enum PlaybackError {
    #[error(transparent)]
    Db(#[from] DbError),
    #[error(transparent)]
    Library(#[from] LibraryError),
    /// No progress row (or no such item) to change.
    #[error("not found")]
    NotFound,
    /// The write was refused, per field (Ecto's `traverse_errors/2`).
    #[error("{}", format_errors(.0))]
    Invalid(BTreeMap<&'static str, Vec<String>>),
}

impl From<sea_orm::DbErr> for PlaybackError {
    fn from(err: sea_orm::DbErr) -> Self {
        PlaybackError::Db(DbError::Query(err))
    }
}

impl Classify for PlaybackError {
    fn kind(&self) -> ErrorKind {
        match self {
            PlaybackError::Db(err) => err.kind(),
            PlaybackError::Library(err) => err.kind(),
            PlaybackError::NotFound => ErrorKind::NotFound,
            PlaybackError::Invalid(_) => ErrorKind::Invalid,
        }
    }
}

/// `PlaybackResolver.format_changeset_errors/1`: `field: msg, msg; field: msg`,
/// fields in name order.
pub fn format_errors(errors: &BTreeMap<&'static str, Vec<String>>) -> String {
    errors
        .iter()
        .map(|(field, msgs)| format!("{field}: {}", msgs.join(", ")))
        .collect::<Vec<_>>()
        .join("; ")
}

/// The playback service. Cheap to clone; build it per request.
#[derive(Clone)]
pub struct Playback {
    pub(crate) db: Db,
    pub(crate) events: EventBus,
    pub(crate) clock: Arc<dyn Clock>,
    pub(crate) library: Library,
}

impl Playback {
    pub fn new(db: Db, events: EventBus, clock: Arc<dyn Clock>) -> Self {
        let library = Library::new(db.clone(), clock.clone(), events.clone());
        Self {
            db,
            events,
            clock,
            library,
        }
    }

    pub fn from_state(state: &AppState) -> Self {
        Self {
            db: state.db.clone(),
            events: state.events.clone(),
            clock: state.clock.clone(),
            library: Library::from_state(state),
        }
    }
}

//! The `library` feature slice. See `AGENTS.md` for what it owns.

mod api;
pub mod api_items;
pub mod browse;
pub mod calendar;
pub mod detail;
pub mod duplicates;
pub mod edits;
pub mod entities;
pub mod files;
pub mod filter;
pub mod graphql;
pub mod home;
pub mod hooks;
pub mod ics;
mod items;
mod legacy;
mod library_status;
pub mod listing;
mod ranking;
pub mod scope;
pub mod search;
mod service;
pub mod settings;
pub mod show_files;
pub mod storage;
pub mod subtitle_subject;
#[cfg(feature = "test-support")]
pub mod test_support;
pub mod trash;
mod trending;
mod trickplay;
pub mod watch;

pub use edits::ItemUpdated;
pub use files::{FileRef, PlayableFile, StreamInfo, StreamKind};
pub use items::poster_url;
pub use library_status::LibraryStatus;
pub use service::{GeneratedMediaBase, Library, LibraryError};
pub use trending::TrendingError;
pub use trickplay::{FileTitle, GeneratedMediaUpdate, Trickplay};

use axum::Router;
use mydia_config::SettingDef;
use mydia_http::{AppState, Feature};
use utoipa::OpenApi as _;

/// The `library` slice, mounted at `/api/v1/library`: the listing, counts,
/// detail, edit, calendar and home routes, the Elixir `/api/v1/media/{id}`,
/// the iCal feed at `/calendar/feed/{token}`, and its setting definitions.
#[derive(Debug, Default, Clone, Copy)]
pub struct LibraryFeature;

impl Feature for LibraryFeature {
    fn name(&self) -> &'static str {
        "library"
    }

    fn routes(&self) -> Router<AppState> {
        api::routes()
            .merge(storage::api::routes())
            .merge(trash::api::routes())
    }

    fn openapi(&self) -> utoipa::openapi::OpenApi {
        let mut doc = api::Doc::openapi();
        doc.merge(storage::api::Doc::openapi());
        doc.merge(trash::api::Doc::openapi());
        doc.merge(duplicates::api::Doc::openapi());
        doc
    }

    fn legacy_routes(&self) -> Router<AppState> {
        legacy::routes()
    }

    /// `GET /calendar/feed/{token}`, the iCal feed.
    fn browser_routes(&self) -> Router<AppState> {
        api::browser_routes()
    }

    fn legacy_openapi(&self) -> utoipa::openapi::OpenApi {
        legacy::Doc::openapi()
    }

    fn settings(&self) -> Vec<SettingDef> {
        settings::defs()
    }
}

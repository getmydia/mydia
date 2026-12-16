//! Bi-directional watch-state sync (`Mydia.WatchSync`): the pure reconciler,
//! the provider trait, the Jellyfin provider and the I/O engine.

pub mod engine;
pub mod jellyfin;
pub mod provider;
pub mod reconciler;

pub use engine::{EngineOptions, RefreshMode, SyncCounts, SyncDirection, WatchSyncEngine};
pub use jellyfin::JellyfinProvider;
pub use provider::{
    ExternalIds, MappingKind, Provider, RemoteMapping, RemoteState, UserScope, WatchSyncError,
};
pub use reconciler::{Change, Decision, Side, merge_remotes, resolve};

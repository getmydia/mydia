//! End-to-end encrypted player backup (`/backup/v1`): vaults, members and
//! slot ciphertext. The relay never sees plaintext. The wire format is the
//! Elixir relay's `docs/backup.md`.
//!
//! [`rules`] is `MetadataRelay.Backup` (the [`Backup`] context), [`auth`] is
//! `Backup.Auth` (the `MydiaSig` header) and [`store`] is `Backup.Store` (the
//! slot files under `BACKUP_DIR`). [`handler`] is `Backup.Handler` (the HTTP
//! routes) and [`sweeper`] is `Backup.Sweeper`.

pub mod auth;
pub mod handler;
pub mod rules;
pub mod store;
pub mod sweeper;

use axum::Router;
use axum::routing::any;

use crate::AppState;

pub use rules::{
    AddedMember, Backup, BackupError, Manifest, ManifestMember, ManifestSlot, MemberChange,
    NewRecovery, NewVault,
};
pub use store::Store;

/// `forward("/backup/v1", to: Backup.Handler)`: every method and path under
/// `/backup/v1` reaches [`handler::dispatch`], which answers its own 404.
pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/backup/v1", any(handler::dispatch))
        .route("/backup/v1/{*rest}", any(handler::dispatch))
}

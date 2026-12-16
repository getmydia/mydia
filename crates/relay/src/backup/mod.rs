//! End-to-end encrypted player backup (`/backup/v1`): vaults, members and
//! slot ciphertext. The relay never sees plaintext. The wire format is the
//! Elixir relay's `docs/backup.md`.
//!
//! [`rules`] is `MetadataRelay.Backup` (the [`Backup`] context), [`auth`] is
//! `Backup.Auth` (the `MydiaSig` header) and [`store`] is `Backup.Store` (the
//! slot files under `BACKUP_DIR`).

pub mod auth;
pub mod rules;
pub mod store;

pub use rules::{
    AddedMember, Backup, BackupError, Manifest, ManifestMember, ManifestSlot, MemberChange,
    NewRecovery, NewVault,
};
pub use store::Store;

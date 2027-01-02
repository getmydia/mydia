//! Hooks other slices implement for the quality slice. The quality slice
//! depends on no slice: each hook's slice registers it in the kernel `Services`
//! registry (`services.insert::<dyn Hook>(Arc)`), and the quality slice looks
//! it up when it starts.
//!
//! - `settings`, which owns `config_settings`, implements
//!   [`DefaultProfileSetting`].
//! - `library`, which owns the media items and files, implements
//!   [`QualityLibrary`].

use async_trait::async_trait;
use sea_orm::DatabaseTransaction;
use uuid::Uuid;

use crate::guide::matching::LibraryFile;

/// The `media.default_quality_profile_id` `config_settings` row, written by
/// `settings` (which owns `config_settings`). At boot `quality` seeds the 8
/// default profiles and asks this hook to store the seeded `Any` profile as
/// the default when no row exists (`Mydia.Settings.QualityProfiles`
/// `maybe_seed_default_quality_profile/0`). Without a hook no row is written.
#[async_trait]
pub trait DefaultProfileSetting: Send + Sync {
    /// Stores `profile_id` as `media.default_quality_profile_id` when no
    /// `config_settings` row for that key exists yet (an empty row counts as
    /// existing: an operator cleared the default and boot must not re-seed
    /// it). Reloads the config. Returns `true` when the row was written.
    async fn seed_default_profile_if_absent(&self, profile_id: Uuid) -> Result<bool, String>;

    /// Stores `profile_id` as `media.default_quality_profile_id` and `guide` as
    /// `quality.guide` on `txn`. Call [`Self::guide_stored`] once it is committed.
    async fn store_guide(
        &self,
        txn: &DatabaseTransaction,
        profile_id: Uuid,
        guide: &str,
    ) -> Result<(), String>;

    /// Reloads the config after [`Self::store_guide`].
    async fn guide_stored(&self) -> Result<(), String>;
}

/// The library as the quality guide reads it.
#[async_trait]
pub trait QualityLibrary: Send + Sync {
    /// The files of every movie and episode, analyzed or not. Trashed files
    /// and extras are left out. A file holding several episodes is listed once
    /// for each.
    async fn files(&self) -> Result<Vec<LibraryFile>, String>;

    /// How many movies and shows have a quality profile of their own that is
    /// not `profile_id`, and so keep it when the default changes.
    async fn titles_with_other_profile(&self, profile_id: Option<Uuid>) -> Result<u64, String>;

    /// Makes every movie and show follow the default profile, on `txn`.
    async fn follow_default_profile(&self, txn: &DatabaseTransaction) -> Result<u64, String>;
}

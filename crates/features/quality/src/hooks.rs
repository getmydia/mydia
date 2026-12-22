//! Hooks other slices implement for the quality slice. The quality slice
//! depends on no slice: each hook's slice registers it in the kernel `Services`
//! registry (`services.insert::<dyn Hook>(Arc)`), and the quality slice looks
//! it up when it starts.
//!
//! - `settings`, which owns `config_settings`, implements
//!   [`DefaultProfileSetting`].

use async_trait::async_trait;
use uuid::Uuid;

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
}

//! Which activity entries a viewer may read (`Mydia.Events.Visibility`).
//! One policy, compiled into the feed's SQL condition ([`scope`]) and the
//! push audience of a new entry ([`audience`]).
//!
//! Guests see `media_item.added` and `media_item.removed`, and their own
//! playback (`playback.started|finished|unwatched` with `actor_type` `user`
//! and `actor_id` their id). Every other role is unrestricted.

use mydia_core::auth::{Principal, Role};
use mydia_events::Audience;
use sea_orm::{ColumnTrait as _, Condition};
use uuid::Uuid;

use crate::activity::{ActivityCategory, ActivityView};
use crate::entities::events;

/// Types every viewer may read.
pub const GUEST_TYPES: [&str; 2] = ["media_item.added", "media_item.removed"];

/// Types a guest may read when they are the acting user.
pub const OWN_TYPES: [&str; 3] = [
    "playback.started",
    "playback.finished",
    "playback.unwatched",
];

fn is_guest(p: &Principal) -> bool {
    p.role == Role::Guest
}

/// The `events` rows `p` may read (`Visibility.scope/2`).
pub fn scope(p: &Principal) -> Condition {
    if !is_guest(p) {
        return Condition::all();
    }
    Condition::any()
        .add(events::Column::Type.is_in(GUEST_TYPES))
        .add(
            Condition::all()
                .add(events::Column::Type.is_in(OWN_TYPES))
                .add(events::Column::ActorType.eq("user"))
                .add(events::Column::ActorId.eq(p.user_id.to_string())),
        )
}

/// Who a new entry is pushed to: guest types to everyone, a user's own
/// playback to that user and readonly and up, the rest to readonly and up.
pub fn audience(event: &ActivityView) -> Audience {
    let kind = event.kind.as_str();
    if GUEST_TYPES.contains(&kind) {
        return Audience::Everyone;
    }
    if OWN_TYPES.contains(&kind) && event.actor_type.as_deref() == Some("user") {
        // The feed compares the text exactly, so only a canonical id matches.
        let actor = event.actor_id.as_deref().and_then(|id| {
            Uuid::parse_str(id)
                .ok()
                .filter(|uuid| uuid.to_string() == id)
        });
        if let Some(actor) = actor {
            return Audience::UserOrMinRole(actor, Role::Readonly);
        }
    }
    Audience::MinRole(Role::Readonly)
}

/// The filter chips `p` may use (`ActivityLive.Index.filter_chips/1` over
/// `Visibility.visible_categories/1`).
pub fn categories(p: &Principal) -> Vec<ActivityCategory> {
    if is_guest(p) {
        vec![
            ActivityCategory::All,
            ActivityCategory::Media,
            ActivityCategory::Playback,
        ]
    } else {
        ActivityCategory::ALL.to_vec()
    }
}

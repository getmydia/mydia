//! Keeps running HLS sessions within their user's access
//! (`Accounts.revoke_stale_access/1`'s `stop_user_sessions` half): when a
//! user's restrictions change, each of their sessions on a file the new
//! scope hides ends. Sessions on files that stay visible keep running, so
//! loosening a restriction interrupts nobody. p2p streams go through the
//! same sessions, so they stop too.

use std::collections::BTreeSet;
use std::sync::Arc;

use mydia_events::access::RestrictionsChanged;
use mydia_http::AppState;
use mydia_http::auth::Authenticator;
use mydia_library::{FileRef, Library};
use tokio::sync::broadcast::error::RecvError;
use uuid::Uuid;

use crate::hls::manager::HlsManager;

/// Subscribes now (so no later change is missed) and reacts in a task of
/// its own for as long as the bus lives. A lagged receiver re-checks every
/// user with a session.
pub fn spawn_watcher(state: &AppState, manager: &Arc<HlsManager>) {
    let mut changes = state.events.subscribe::<RestrictionsChanged>();
    let state = state.clone();
    let manager = Arc::downgrade(manager);
    tokio::spawn(async move {
        loop {
            let users: Vec<Uuid> = match changes.recv().await {
                Ok(change) => vec![change.user_id],
                Err(RecvError::Lagged(_)) => {
                    let Some(manager) = manager.upgrade() else {
                        return;
                    };
                    let users: BTreeSet<Uuid> =
                        manager.list().await.iter().map(|s| s.user_id).collect();
                    users.into_iter().collect()
                }
                Err(RecvError::Closed) => return,
            };
            let Some(manager) = manager.upgrade() else {
                return;
            };
            for user_id in users {
                revoke_stale(&state, &manager, user_id).await;
            }
        }
    });
}

/// Ends `user_id`'s sessions on files their current principal may no longer
/// play (every session when the user is gone). As in Elixir, a file that
/// fails to authorize for any reason ends its session; a principal that
/// cannot be loaded at all leaves the sessions alone.
pub async fn revoke_stale(state: &AppState, manager: &Arc<HlsManager>, user_id: Uuid) -> usize {
    let Some(auth) = state.services.get::<dyn Authenticator>() else {
        return 0;
    };
    let principal = match auth.stream_link(user_id).await {
        Ok(principal) => principal,
        Err(error) => {
            tracing::warn!(%user_id, ?error, "could not reload a user after a restriction change");
            return 0;
        }
    };
    let library = Library::from_state(state);
    manager
        .stop_user_sessions(user_id, |file_id| {
            let library = &library;
            let principal = principal.as_ref();
            async move {
                match principal {
                    Some(p) => library
                        .playable_file(p, FileRef::File(file_id))
                        .await
                        .is_ok(),
                    None => false,
                }
            }
        })
        .await
}

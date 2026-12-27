//! Keeps running HLS sessions within their user's access
//! (`Accounts.revoke_stale_access/1`'s `stop_user_sessions` half): when a
//! user's restrictions change, each of their sessions on a file the new
//! scope hides ends. Sessions on files that stay visible keep running, so
//! loosening a restriction interrupts nobody. p2p streams go through the
//! same sessions, so they stop too.

use std::collections::BTreeSet;
use std::sync::Arc;

use mydia_core::auth::Principal;
use mydia_events::access::RestrictionsChanged;
use mydia_http::AppState;
use mydia_http::auth::Authenticator;
use mydia_library::{FileRef, Library, LibraryError, PlayableFile};
use tokio::sync::broadcast::error::RecvError;
use uuid::Uuid;

use crate::error::StreamingError;
use crate::hls::manager::{HlsManager, SessionInfo, SessionOpts};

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

/// The remux access re-check (`recheck_remux_access/2`): the user as they
/// are now (a deleted user is gone) against the file with their current
/// restrictions. A failed lookup keeps the stream running.
pub(crate) async fn still_allowed(state: &AppState, user_id: Uuid, file_id: Uuid) -> bool {
    let Some(auth) = state.services.get::<dyn Authenticator>() else {
        return true;
    };
    let principal = match auth.stream_link(user_id).await {
        Ok(Some(p)) => p,
        Ok(None) => return false,
        Err(_) => return true,
    };
    match Library::from_state(state)
        .playable_file(&principal, FileRef::File(file_id))
        .await
    {
        Err(LibraryError::NotFound | LibraryError::NoFiles) => false,
        Ok(_) | Err(_) => true,
    }
}

/// [`HlsManager::start`], for a `file` its caller has just authorized. A
/// start may wait for others, and a restriction change meanwhile finds no
/// session to end, so the file is checked again once the session exists.
pub async fn start(
    state: &AppState,
    manager: &Arc<HlsManager>,
    p: &Principal,
    file: &PlayableFile,
    opts: SessionOpts,
) -> Result<SessionInfo, StreamingError> {
    let info = manager.start(p, file, opts).await?;
    if still_allowed(state, p.user_id, file.id).await {
        return Ok(info);
    }
    manager.end(p, info.id).await;
    Err(StreamingError::MediaFileNotFound)
}

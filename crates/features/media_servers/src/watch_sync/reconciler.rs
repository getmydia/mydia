//! Pure three-way merge between local state, remote state and the last-agreed
//! snapshot (`Mydia.WatchSync.Reconciler`).

use chrono::{DateTime, Utc};

/// A watch state from either side or the snapshot.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Side {
    pub watched: bool,
    pub position_seconds: Option<i32>,
    pub at: Option<DateTime<Utc>>,
}

/// The change to apply after reconciliation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Change {
    pub watched: bool,
    pub position_seconds: Option<i32>,
}

/// What resolving one item decided.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Decision {
    /// Apply the change remotely.
    Push(Change),
    /// Apply the change locally.
    Pull(Change),
    /// Both sides already agree; update the snapshot.
    RecordOnly(Change),
    /// Nothing changed.
    Noop,
}

/// Position changes below this many seconds are noise.
pub const POSITION_NOISE_THRESHOLD_SECONDS: i32 = 10;

/// `Reconciler.resolve/3`.
pub fn resolve(local: &Side, remote: &Side, snapshot: Option<&Side>) -> Decision {
    let Some(snapshot) = snapshot else {
        // First sync for this item: no basis for detecting an unwatch, so
        // union rather than risk deleting history that predates the snapshot.
        if local.watched && !remote.watched {
            return Decision::Push(change(true, local.position_seconds));
        }
        if remote.watched && !local.watched {
            return Decision::Pull(change(true, remote.position_seconds));
        }
        return Decision::RecordOnly(change(local.watched, newest_position(local, remote)));
    };
    let local_changed = local.watched != snapshot.watched;
    let remote_changed = remote.watched != snapshot.watched;
    if local_changed && remote_changed {
        Decision::RecordOnly(change(local.watched, newest_position(local, remote)))
    } else if local_changed {
        Decision::Push(change(local.watched, local.position_seconds))
    } else if remote_changed {
        Decision::Pull(change(remote.watched, remote.position_seconds))
    } else {
        resolve_position(local, remote, snapshot)
    }
}

fn resolve_position(local: &Side, remote: &Side, snapshot: &Side) -> Decision {
    let local_delta = position_delta(local.position_seconds, snapshot.position_seconds);
    let remote_delta = position_delta(remote.position_seconds, snapshot.position_seconds);
    if local_delta >= POSITION_NOISE_THRESHOLD_SECONDS && local_delta >= remote_delta {
        Decision::Push(change(local.watched, local.position_seconds))
    } else if remote_delta >= POSITION_NOISE_THRESHOLD_SECONDS {
        Decision::Pull(change(remote.watched, remote.position_seconds))
    } else {
        Decision::Noop
    }
}

fn position_delta(a: Option<i32>, b: Option<i32>) -> i32 {
    match (a, b) {
        (Some(a), Some(b)) => (a - b).abs(),
        _ => 0,
    }
}

fn newest_position(local: &Side, remote: &Side) -> Option<i32> {
    match compare_times(local.at.as_ref(), remote.at.as_ref()) {
        std::cmp::Ordering::Less => remote.position_seconds,
        _ => local.position_seconds,
    }
}

fn compare_times(a: Option<&DateTime<Utc>>, b: Option<&DateTime<Utc>>) -> std::cmp::Ordering {
    match (a, b) {
        (None, None) => std::cmp::Ordering::Equal,
        (None, Some(_)) => std::cmp::Ordering::Less,
        (Some(_), None) => std::cmp::Ordering::Greater,
        (Some(a), Some(b)) => a.cmp(b),
    }
}

fn change(watched: bool, position_seconds: Option<i32>) -> Change {
    Change {
        watched,
        position_seconds,
    }
}

/// `Reconciler.merge_remotes/1`: folds several remote copies of one local
/// item into a single remote side. The item is watched if any copy is;
/// position and time come from the most recently played copy.
pub fn merge_remotes(sides: &[Side]) -> Side {
    let mut source: Option<&Side> = None;
    let mut best_key: Option<(u8, i64, i32)> = None;
    for side in sides {
        let key = recency_key(side);
        if best_key.is_none_or(|best| key > best) {
            best_key = Some(key);
            source = Some(side);
        }
    }
    let source = source.cloned().unwrap_or(Side {
        watched: false,
        position_seconds: None,
        at: None,
    });
    Side {
        watched: sides.iter().any(|s| s.watched),
        position_seconds: source.position_seconds,
        at: source.at,
    }
}

fn recency_key(side: &Side) -> (u8, i64, i32) {
    match side.at {
        None => (0, 0, side.position_seconds.unwrap_or(0)),
        Some(at) => (1, at.timestamp_micros(), side.position_seconds.unwrap_or(0)),
    }
}

//! How many engine calls run at once (`Mydia.Indexers.Cardigann.Wasm.Slots`).

use std::sync::{Arc, LazyLock};

use tokio::sync::{OwnedSemaphorePermit, Semaphore};
use tokio::time::{Instant, timeout_at};

/// A call may use up to 512 MB, so more at once could exhaust a small server.
const CONCURRENT_SEARCHES: usize = 2;

/// Beside the searches. Someone is waiting for a grab, and one search over many
/// indexers can hold the slots above for minutes.
const CONCURRENT_GRABS: usize = 1;

/// Clones share the same slots.
#[derive(Clone)]
pub struct Slots {
    searches: Arc<Semaphore>,
    grabs: Arc<Semaphore>,
}

impl Slots {
    /// Slots shared with nothing else, for tests: the process-wide ones would
    /// make tests of the same process wait for each other.
    #[must_use]
    #[expect(
        clippy::new_without_default,
        reason = "a default would hide that these are not the process-wide slots"
    )]
    pub fn new() -> Self {
        Self {
            searches: Arc::new(Semaphore::new(CONCURRENT_SEARCHES)),
            grabs: Arc::new(Semaphore::new(CONCURRENT_GRABS)),
        }
    }

    /// The slots every adapter of this process uses. While one component
    /// replaces another both can run calls, and memory is shared by all.
    #[must_use]
    pub fn process_wide() -> Self {
        static SLOTS: LazyLock<Slots> = LazyLock::new(Slots::new);
        SLOTS.clone()
    }

    /// Waits for a free slot, until `deadline`. Dropping the permit frees it.
    pub async fn search(&self, deadline: Instant) -> Option<OwnedSemaphorePermit> {
        acquire(&self.searches, deadline).await
    }

    /// Like [`Self::search`], for a grab.
    pub async fn grab(&self, deadline: Instant) -> Option<OwnedSemaphorePermit> {
        acquire(&self.grabs, deadline).await
    }
}

async fn acquire(slots: &Arc<Semaphore>, deadline: Instant) -> Option<OwnedSemaphorePermit> {
    let permit = timeout_at(deadline, Arc::clone(slots).acquire_owned()).await;
    // Never closed, so an error can only be the deadline.
    permit.ok()?.ok()
}

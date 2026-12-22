//! How many engine calls run at once (`Mydia.Indexers.Cardigann.Wasm.Slots`).

use std::sync::{Arc, LazyLock};

use tokio::sync::{OwnedSemaphorePermit, Semaphore};
use tokio::time::{Instant, timeout_at};

use super::codec::timed_out;
use crate::error::IndexerError;

/// A call may use up to 512 MB, so more at once could exhaust a small server.
const CONCURRENT_CALLS: usize = 2;

/// Clones share the same slots.
#[derive(Clone)]
pub struct Slots(Arc<Semaphore>);

impl Slots {
    /// Slots shared with nothing else, for tests: the process-wide ones would
    /// make tests of the same process wait for each other.
    #[must_use]
    #[allow(
        clippy::new_without_default,
        reason = "a default would hide that these are not the process-wide slots"
    )]
    pub fn new() -> Self {
        Self(Arc::new(Semaphore::new(CONCURRENT_CALLS)))
    }

    /// The slots every adapter of this process uses. While one component
    /// replaces another both can run calls, and memory is shared by all.
    #[must_use]
    pub fn process_wide() -> Self {
        static SLOTS: LazyLock<Slots> = LazyLock::new(Slots::new);
        SLOTS.clone()
    }

    /// Waits for a free slot, until `deadline`. Dropping the permit frees it.
    pub async fn acquire(&self, deadline: Instant) -> Result<OwnedSemaphorePermit, IndexerError> {
        match timeout_at(deadline, Arc::clone(&self.0).acquire_owned()).await {
            Ok(Ok(permit)) => Ok(permit),
            // Never closed, so an error can only be the deadline.
            Ok(Err(_)) | Err(_) => Err(timed_out()),
        }
    }
}

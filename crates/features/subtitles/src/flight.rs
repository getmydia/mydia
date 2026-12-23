//! Single flight by target path, two ways. [`gate`] queues callers that want
//! the same file, so each finds it written when its turn comes. [`share`] runs
//! the work once in its own task and hands every waiting caller its result,
//! a failure included.

use std::collections::HashMap;
use std::future::Future;
use std::path::{Path, PathBuf};
use std::sync::{Arc, LazyLock, Mutex, PoisonError, Weak};

use tokio::sync::watch;

/// A shared run's body, or why it failed.
type Outcome = Result<String, String>;
type Running = watch::Receiver<Option<Outcome>>;
static RUNNING: LazyLock<Mutex<HashMap<PathBuf, Running>>> = LazyLock::new(Mutex::default);

/// Removes a run's entry when its task ends, however it ends.
struct Slot(PathBuf);

impl Drop for Slot {
    fn drop(&mut self) {
        RUNNING
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .remove(&self.0);
    }
}

/// The outcome of the run for `path`: the one under way, or else `work` in a
/// new task, which keeps going when every caller has hung up. Nothing is
/// remembered once it ends, so `work` must itself look for an earlier result.
pub(crate) async fn share(
    path: &Path,
    work: impl Future<Output = Outcome> + Send + 'static,
) -> Outcome {
    let mut running = join_or_start(path, work);
    match running.wait_for(Option::is_some).await {
        Ok(outcome) => outcome.clone().unwrap_or_else(|| Err(stopped())),
        // The task ended without sending: it panicked.
        Err(_) => Err(stopped()),
    }
}

fn stopped() -> String {
    "the shared run stopped without a result".to_owned()
}

fn join_or_start(path: &Path, work: impl Future<Output = Outcome> + Send + 'static) -> Running {
    let mut running = RUNNING.lock().unwrap_or_else(PoisonError::into_inner);
    if let Some(existing) = running.get(path) {
        return existing.clone();
    }
    let (done, result) = watch::channel(None);
    running.insert(path.to_owned(), result.clone());
    drop(running);
    let slot = Slot(path.to_owned());
    tokio::spawn(async move {
        let outcome = work.await;
        // Removed before sending, so a later caller never joins a finished run.
        drop(slot);
        done.send_replace(Some(outcome));
    });
    result
}

type Gate = tokio::sync::Mutex<()>;
static GATES: LazyLock<Mutex<HashMap<PathBuf, Weak<Gate>>>> = LazyLock::new(Mutex::default);

/// One gate per target path: concurrent callers wait and then find the file
/// (`SingleFlight.run(.., :wait, ..)`).
pub(crate) fn gate(path: &Path) -> Arc<Gate> {
    let mut gates = GATES.lock().unwrap_or_else(PoisonError::into_inner);
    gates.retain(|_, weak| weak.strong_count() > 0);
    if let Some(existing) = gates.get(path).and_then(Weak::upgrade) {
        return existing;
    }
    let fresh = Arc::new(Gate::new(()));
    gates.insert(path.to_owned(), Arc::downgrade(&fresh));
    fresh
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn a_panicked_run_fails_its_waiters_and_is_forgotten() {
        let path = Path::new("panicked-run");
        let (a, b) = tokio::join!(
            share(path, async { panic!("boom") }),
            share(path, async { Ok("second".to_owned()) })
        );
        assert_eq!((a, b), (Err(stopped()), Err(stopped())));
        assert_eq!(
            share(path, async { Ok("third".to_owned()) }).await,
            Ok("third".to_owned())
        );
    }
}

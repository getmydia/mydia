//! Single flight by target path: callers that want the same file queue on one
//! gate and find it written when their turn comes.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, LazyLock, Mutex, PoisonError, Weak};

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

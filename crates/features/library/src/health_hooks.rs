//! `library`'s `LibraryRootHealthSource` for system's fatal health alerts:
//! probes each enabled local library root with Elixir's five-second limit
//! (`Mydia.Health.Alerts.DirProbe`) and reports the missing or hung ones.

use std::collections::HashSet;
use std::sync::{Mutex, OnceLock};
use std::time::Duration;

use mydia_system::hooks::{LibraryRootHealthSource, LibraryRootObservation, LibraryRootState};

use crate::Library;

/// The directory probe timeout (`DirProbe.@timeout`).
const DIR_PROBE_TIMEOUT: Duration = Duration::from_secs(5);

/// Paths with a probe still blocked in the kernel: until it returns, later
/// probes of the same path answer timeout without starting another.
static HUNG_PROBES: OnceLock<Mutex<HashSet<String>>> = OnceLock::new();

fn hung() -> &'static Mutex<HashSet<String>> {
    HUNG_PROBES.get_or_init(|| Mutex::new(HashSet::new()))
}

/// Returns `None` when the path is a directory, `Some(Missing)` otherwise,
/// and `Some(Timeout)` when the probe did not answer in five seconds.
async fn probe_dir(path: String) -> Option<LibraryRootState> {
    {
        let set = hung()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if set.contains(&path) {
            return Some(LibraryRootState::Timeout);
        }
    }
    hung()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .insert(path.clone());
    let blocking_path = path.clone();
    let handle = tokio::task::spawn_blocking(move || {
        let is_dir = std::fs::metadata(&blocking_path).is_ok_and(|meta| meta.is_dir());
        hung()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .remove(&blocking_path);
        is_dir
    });
    match tokio::time::timeout(DIR_PROBE_TIMEOUT, handle).await {
        Ok(Ok(true)) => None,
        Ok(_) => Some(LibraryRootState::Missing),
        Err(_) => Some(LibraryRootState::Timeout),
    }
}

/// The local-root probe, registered by `LibraryFeature::provide` and
/// configured with the slice's `Library` in `start`.
pub struct LibraryRootHealth {
    library: OnceLock<Library>,
}

impl LibraryRootHealth {
    pub fn new() -> Self {
        Self {
            library: OnceLock::new(),
        }
    }

    pub fn configure(&self, library: Library) {
        let _ = self.library.set(library);
    }
}

impl Default for LibraryRootHealth {
    fn default() -> Self {
        Self::new()
    }
}

#[async_trait::async_trait]
impl LibraryRootHealthSource for LibraryRootHealth {
    async fn failing_roots(&self) -> Result<Vec<LibraryRootObservation>, String> {
        let Some(library) = self.library.get() else {
            return Ok(Vec::new());
        };
        let Some(paths) = library.paths.clone() else {
            return Ok(Vec::new());
        };
        let roots = paths.list().await?;
        let mut failing = Vec::new();
        for root in roots {
            if root.path.is_empty() || crate::storage::is_s3_path(&root.path) {
                continue;
            }
            let Some(state) = probe_dir(root.path.clone()).await else {
                continue;
            };
            failing.push(LibraryRootObservation {
                key: root.id,
                path: root.path,
                state,
            });
        }
        Ok(failing)
    }
}

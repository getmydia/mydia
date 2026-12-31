//! Task spawning and timers that work on both native and wasm targets.

/// Timers that work on both targets.
///
/// `tokio::time` needs a tokio reactor to drive it and there is none in a
/// browser, and `std::time::Instant::now` panics outright on
/// `wasm32-unknown-unknown`. Both would compile and then fail at runtime,
/// which is the worst shape for a portability bug. `n0_future::time` is
/// tokio's on native and the browser's timer APIs on wasm.
pub use n0_future::time;

#[cfg(not(target_arch = "wasm32"))]
mod imp {
    use std::sync::OnceLock;
    use tokio::runtime::Runtime;

    static RUNTIME: OnceLock<Runtime> = OnceLock::new();

    #[expect(
        clippy::expect_used,
        reason = "the shared runtime backs every Host; if the OS cannot start its worker threads there is nothing to fall back to, and returning an error would change Host::new"
    )]
    fn runtime() -> &'static Runtime {
        RUNTIME.get_or_init(|| {
            Runtime::new().expect("failed to create the mydia_p2p_core tokio runtime")
        })
    }

    /// Run a task on this crate's own runtime.
    ///
    /// Callable from any thread: `Host::new` is called from ones with no
    /// ambient runtime, such as the Dart isolate thread. And always this
    /// runtime, even where there is another, so a connection outlives the
    /// runtime of whoever happened to dial it.
    pub fn spawn<F>(future: F) -> tokio::task::JoinHandle<F::Output>
    where
        F: std::future::Future + Send + 'static,
        F::Output: Send + 'static,
    {
        runtime().spawn(future)
    }

    /// Run a long computation on this crate's own runtime, on a thread where it
    /// holds up no task.
    pub fn spawn_blocking<F, T>(work: F) -> tokio::task::JoinHandle<T>
    where
        F: FnOnce() -> T + Send + 'static,
        T: Send + 'static,
    {
        runtime().spawn_blocking(work)
    }

    /// Block the calling thread on `future`, on this crate's runtime. For
    /// callers that are not async, which must not be on a runtime thread.
    pub fn block_on<F: std::future::Future>(future: F) -> F::Output {
        runtime().block_on(future)
    }
}

/// A browser has a single implicit executor, and iroh's futures there are not
/// `Send`.
#[cfg(target_arch = "wasm32")]
mod imp {
    pub use n0_future::task::spawn;
}

pub use imp::spawn;
#[cfg(not(target_arch = "wasm32"))]
pub use imp::{block_on, spawn_blocking};

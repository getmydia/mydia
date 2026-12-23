//! Periodic background work, the Rust side of the Elixir `GenServer`s that
//! reschedule themselves with `Process.send_after/3`. Each job is a task in
//! one `JoinSet`; [`Jobs::shutdown`] cancels them all.

use std::future::Future;
use std::pin::Pin;
use std::time::Duration;

use tokio::task::{AbortHandle, JoinSet};

/// One run of a periodic job.
pub type BoxFuture = Pin<Box<dyn Future<Output = ()> + Send + 'static>>;

#[derive(Default)]
pub struct Jobs {
    set: JoinSet<()>,
    names: Vec<&'static str>,
}

/// Aborts a run when the job loop that awaits it is cancelled.
struct AbortOnDrop(AbortHandle);

impl Drop for AbortOnDrop {
    fn drop(&mut self) {
        self.0.abort();
    }
}

impl Jobs {
    pub fn new() -> Jobs {
        Jobs::default()
    }

    /// Runs `f()` every `every`, the first time `every` after the call, the
    /// next `every` after the previous run ends (as `Process.send_after` at
    /// the end of a `handle_info`). A run that panics is logged and the job
    /// carries on, as a supervisor restarts a crashed `GenServer`.
    pub fn spawn_periodic(
        &mut self,
        name: &'static str,
        every: Duration,
        f: impl Fn() -> BoxFuture + Send + Sync + 'static,
    ) {
        self.names.push(name);
        self.set.spawn(async move {
            loop {
                tokio::time::sleep(every).await;
                let run = tokio::spawn(f());
                let _guard = AbortOnDrop(run.abort_handle());
                if let Err(error) = run.await
                    && error.is_panic()
                {
                    tracing::error!("job {name} crashed: {error}");
                }
            }
        });
    }

    /// Runs a long-lived task until shutdown.
    pub fn spawn(&mut self, name: &'static str, task: impl Future<Output = ()> + Send + 'static) {
        self.names.push(name);
        self.set.spawn(task);
    }

    /// The names of the jobs registered so far.
    pub fn names(&self) -> &[&'static str] {
        &self.names
    }

    /// Cancels every job (a run in progress stops at its next await) and
    /// waits until all have stopped.
    pub async fn shutdown(mut self) {
        self.set.abort_all();
        while self.set.join_next().await.is_some() {}
    }
}

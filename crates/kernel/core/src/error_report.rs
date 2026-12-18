//! The hook every crate reports unexpected failures through, so they reach
//! the system slice's error tracker (`ErrorTracker.report/3` in Elixir)
//! without depending on it. The `system` slice registers the implementation
//! in `Services` as `dyn ErrorReporter`; a caller that finds none reports
//! nothing.
//!
//! Errors group by `(kind, source line, source function)` like
//! `ErrorTracker.Error.new/3`, so `kind` is the Elixir exception module name
//! (`Oban.PerformError`, `RuntimeError`) or, for Rust-only failures, the
//! error type's name; never one catch-all name.

use std::any::Any;
use std::future::Future;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::pin::Pin;
use std::task::{Context, Poll};

use serde_json::{Map, Value};

/// The kind a caught panic is reported under: the engine writes the same
/// `RuntimeError` in a failed job's error text.
pub const PANIC_KIND: &str = "RuntimeError";

/// One frame of a report's stack (`ErrorTracker.Stacktrace.Line`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StackFrame {
    /// The OTP application, `mydia` for this program's own frames.
    pub application: String,
    pub module: String,
    pub function: String,
    pub arity: u32,
    pub file: String,
    pub line: Option<u32>,
}

impl StackFrame {
    /// A frame of this program (`mydia`) without a file or line, as the
    /// synthesized `Worker.perform/2` frame of an Oban job error.
    #[must_use]
    pub fn new(module: impl Into<String>, function: impl Into<String>, arity: u32) -> Self {
        Self {
            application: "mydia".to_owned(),
            module: module.into(),
            function: function.into(),
            arity,
            file: String::new(),
            line: None,
        }
    }
}

/// An explicit failure site, for reports that have no stack of their own.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ErrorSource {
    pub line: String,
    pub function: String,
}

/// A failure to record in the error tracker.
#[derive(Debug, Clone, PartialEq)]
pub struct ErrorReport {
    /// The exception module name (`Oban.PerformError`, `RuntimeError`).
    pub kind: String,
    /// `Exception.message/1`.
    pub reason: String,
    pub stacktrace: Vec<StackFrame>,
    /// Overrides the site derived from the stack.
    pub source: Option<ErrorSource>,
    /// Stored with the occurrence (`ErrorTracker.set_context/1`).
    pub context: Map<String, Value>,
    pub breadcrumbs: Vec<String>,
}

impl ErrorReport {
    #[must_use]
    pub fn new(kind: impl Into<String>, reason: impl Into<String>) -> Self {
        Self {
            kind: kind.into(),
            reason: reason.into(),
            stacktrace: Vec::new(),
            source: None,
            context: Map::new(),
            breadcrumbs: Vec::new(),
        }
    }

    /// A caught panic ([`catch_panic`]) as Elixir's `RuntimeError`.
    #[must_use]
    pub fn panic(message: impl Into<String>) -> Self {
        Self::new(PANIC_KIND, message)
    }

    #[must_use]
    pub fn frame(mut self, frame: StackFrame) -> Self {
        self.stacktrace.push(frame);
        self
    }

    #[must_use]
    pub fn source(mut self, line: impl Into<String>, function: impl Into<String>) -> Self {
        self.source = Some(ErrorSource {
            line: line.into(),
            function: function.into(),
        });
        self
    }

    #[must_use]
    pub fn context(mut self, key: &str, value: impl Into<Value>) -> Self {
        self.context.insert(key.to_owned(), value.into());
        self
    }
}

/// Records an [`ErrorReport`]; never blocks and never fails (an error
/// tracker that cannot store a report logs it).
pub trait ErrorReporter: Send + Sync {
    fn report(&self, report: ErrorReport);
}

/// The text of a panic payload.
#[must_use]
pub fn panic_message(payload: &(dyn Any + Send)) -> String {
    if let Some(s) = payload.downcast_ref::<&str>() {
        (*s).to_owned()
    } else if let Some(s) = payload.downcast_ref::<String>() {
        s.clone()
    } else {
        "the task panicked".to_owned()
    }
}

/// Runs `future`, turning a panic while it is polled into `Err(message)`:
/// Elixir's per-item `rescue` that keeps a pass going after one bad item.
pub fn catch_panic<F: Future>(future: F) -> CatchPanic<F> {
    CatchPanic {
        future: Box::pin(future),
    }
}

/// The future of [`catch_panic`].
pub struct CatchPanic<F: Future> {
    future: Pin<Box<F>>,
}

impl<F: Future> Future for CatchPanic<F> {
    type Output = Result<F::Output, String>;

    fn poll(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Self::Output> {
        match catch_unwind(AssertUnwindSafe(|| self.future.as_mut().poll(cx))) {
            Ok(Poll::Pending) => Poll::Pending,
            Ok(Poll::Ready(value)) => Poll::Ready(Ok(value)),
            Err(payload) => Poll::Ready(Err(panic_message(&*payload))),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn catch_panic_passes_values_and_turns_panics_into_messages() {
        assert_eq!(catch_panic(async { 7 }).await, Ok(7));
        let caught = catch_panic(async {
            tokio::task::yield_now().await;
            panic!("kaboom {}", 1);
        })
        .await;
        assert_eq!(caught.map(|(): ()| ()), Err("kaboom 1".to_owned()));
        let caught = catch_panic(async { std::panic::panic_any(5_u8) }).await;
        assert_eq!(caught.map(|(): ()| ()), Err("the task panicked".to_owned()));
    }

    #[test]
    fn builders_fill_the_report() {
        let report = ErrorReport::panic("boom")
            .frame(StackFrame::new("Mydia.Jobs.X", "perform", 2))
            .context("job.id", 4);
        assert_eq!(report.kind, "RuntimeError");
        assert_eq!(report.stacktrace[0].application, "mydia");
        assert_eq!(report.context["job.id"], 4);
    }
}

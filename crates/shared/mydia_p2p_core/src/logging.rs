//! Forwards `tracing` events to the newest host's event channel.

use std::sync::{Once, RwLock};
use tokio::sync::mpsc;
use tracing_subscriber::{layer::SubscriberExt, util::SubscriberInitExt, EnvFilter, Layer};

use crate::Event;

/// Where forwarded logs go: the newest host's event channel.
///
/// `init_tracing` swaps the sender in every time a host starts, so a host
/// started after another one stopped (remote access switched off and on again)
/// receives the logs. `stop_forwarding` takes it out when that host stops,
/// which lets its event channel close.
static LOG_TX: RwLock<Option<mpsc::Sender<Event>>> = RwLock::new(None);

/// The tracing subscriber can only be installed once per process.
static TRACING_INIT: Once = Once::new();

/// Custom tracing layer that forwards logs through the event channel
struct EventLogLayer;

impl<S> Layer<S> for EventLogLayer
where
    S: tracing::Subscriber,
{
    fn on_event(
        &self,
        event: &tracing::Event<'_>,
        _ctx: tracing_subscriber::layer::Context<'_, S>,
    ) {
        let tx = LOG_TX.read().ok().and_then(|guard| guard.clone());

        if let Some(tx) = tx {
            // Extract message from event
            let mut message = String::new();
            let mut visitor = MessageVisitor(&mut message);
            event.record(&mut visitor);

            let log_event = Event::Log {
                level: (*event.metadata().level()).into(),
                target: event.metadata().target().to_string(),
                message,
            };

            // Non-blocking send - drop if channel is full
            let _ = tx.try_send(log_event);
        }
    }
}

/// The layer that turns `tracing` events into `Event::Log` on the newest
/// host's event channel.
///
/// `init_tracing` installs it itself when the process has no subscriber yet.
/// A process that installs its own subscriber first,
/// as the Flutter player does in `init_app`, must add this layer to it, or its
/// hosts never produce `Event::Log`.
pub fn event_log_layer<S>() -> impl Layer<S>
where
    S: tracing::Subscriber,
{
    EventLogLayer
}

/// Visitor to extract the message field from a tracing event
struct MessageVisitor<'a>(&'a mut String);

impl tracing::field::Visit for MessageVisitor<'_> {
    fn record_debug(&mut self, field: &tracing::field::Field, value: &dyn std::fmt::Debug) {
        if field.name() == "message" {
            *self.0 = format!("{value:?}");
        } else if self.0.is_empty() {
            // If no message field, use the first field
            *self.0 = format!("{}: {:?}", field.name(), value);
        }
    }

    fn record_str(&mut self, field: &tracing::field::Field, value: &str) {
        if field.name() == "message" {
            *self.0 = value.to_string();
        } else if self.0.is_empty() {
            *self.0 = format!("{}: {}", field.name(), value);
        }
    }
}

/// Point the log layer at this host's event channel, installing the
/// subscriber on first use.
pub(crate) fn init_tracing(event_tx: mpsc::Sender<Event>) {
    if let Ok(mut current) = LOG_TX.write() {
        *current = Some(event_tx);
    }

    TRACING_INIT.call_once(|| {
        // Env filter defaults to info and can be overridden with RUST_LOG.
        let filter = EnvFilter::try_from_default_env()
            .unwrap_or_else(|_| EnvFilter::new("info,iroh=info,noq=warn,rustls=warn"));

        // Each layer carries its own filter, so the opt-in trace file can run
        // at `trace` while the forwarding stays at the level above.
        let registry = tracing_subscriber::registry().with(EventLogLayer.with_filter(filter));
        #[cfg(not(target_arch = "wasm32"))]
        {
            let trace_file = crate::trace_file::layer();
            let trace_requested = trace_file.is_some();
            if let Err(e) = registry.with(trace_file).try_init() {
                // Another subscriber got there first, so the requested trace
                // file will stay empty. Nothing else would say so.
                if trace_requested {
                    #[expect(
                        clippy::print_stderr,
                        reason = "the subscriber that would carry this failed to install"
                    )]
                    {
                        eprintln!("mydia_p2p_core: MYDIA_P2P_TRACE_FILE is set but tracing could not be installed: {e}");
                    }
                }
            }
        }
        #[cfg(target_arch = "wasm32")]
        let _ = registry.try_init();
    });
}

/// Stop forwarding to `event_tx`, unless a newer host has taken over.
pub(crate) fn stop_forwarding(event_tx: &mpsc::Sender<Event>) {
    if let Ok(mut current) = LOG_TX.write() {
        if current.as_ref().is_some_and(|tx| tx.same_channel(event_tx)) {
            *current = None;
        }
    }
}

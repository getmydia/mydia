//! Typed in-process event bus.
//!
//! Slices publish plain structs implementing [`Event`]. Consumers either
//! subscribe to one concrete event type ([`EventBus::subscribe`]) or to every
//! event as a JSON [`Envelope`] ([`EventBus::subscribe_all`], for SSE and
//! GraphQL subscriptions).
//!
//! Delivery is best-effort and non-blocking: each channel is a bounded
//! `tokio::sync::broadcast`, so a slow subscriber sees `RecvError::Lagged`
//! instead of slowing publishers down.

pub mod access;
pub mod activity;
pub mod built_in;
pub mod tools;
pub mod vpn;

use std::any::{Any, TypeId};
use std::collections::HashMap;
use std::sync::{Arc, RwLock};

use chrono::{DateTime, Utc};
use mydia_core::auth::Role;
use mydia_core::clock::{Clock, SystemClock};
use serde::Serialize;
use tokio::sync::broadcast;
use uuid::Uuid;

/// A domain event with a stable topic name.
pub trait Event: Clone + Serialize + Send + Sync + 'static {
    const TOPIC: &'static str;

    /// The least number of events this type's channel buffers per
    /// subscriber, for types published in bursts larger than the bus
    /// capacity (the channel holds the larger of the two).
    const MIN_CAPACITY: usize = 0;

    /// Who may see this event on push channels (SSE, GraphQL subscriptions).
    fn audience(&self) -> Audience {
        Audience::Everyone
    }
}

/// Which signed-in users a published event is delivered to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Audience {
    Everyone,
    /// Users with at least this role.
    MinRole(Role),
    /// This user, or anyone with at least this role.
    UserOrMinRole(Uuid, Role),
    Nobody,
}

/// Type-erased form of a published event, as delivered to `subscribe_all`.
#[derive(Debug, Clone, Serialize)]
pub struct Envelope {
    pub topic: &'static str,
    pub at: DateTime<Utc>,
    pub payload: serde_json::Value,
    /// Delivery filter; never sent to clients.
    #[serde(skip)]
    pub audience: Audience,
}

struct Inner {
    capacity: usize,
    clock: Arc<dyn Clock>,
    all: broadcast::Sender<Envelope>,
    /// `TypeId::of::<E>()` -> `broadcast::Sender<E>`. Locks are never held
    /// across an await (nothing here is async).
    typed: RwLock<HashMap<TypeId, Box<dyn Any + Send + Sync>>>,
}

/// Cloneable handle to a shared in-process event bus.
#[derive(Clone)]
pub struct EventBus {
    inner: Arc<Inner>,
}

impl std::fmt::Debug for EventBus {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("EventBus")
            .field("capacity", &self.inner.capacity)
            .finish_non_exhaustive()
    }
}

impl EventBus {
    /// Create a bus whose channels each buffer `capacity` events per
    /// subscriber before the slowest ones start lagging. Uses the system clock.
    pub fn new(capacity: usize) -> Self {
        Self::with_clock(capacity, Arc::new(SystemClock))
    }

    /// Like [`EventBus::new`], with an injected clock for deterministic `at`.
    ///
    /// # Panics
    /// If `capacity` is zero (a `tokio::sync::broadcast` requirement).
    pub fn with_clock(capacity: usize, clock: Arc<dyn Clock>) -> Self {
        let (all, _) = broadcast::channel(capacity);
        Self {
            inner: Arc::new(Inner {
                capacity,
                clock,
                all,
                typed: RwLock::new(HashMap::new()),
            }),
        }
    }

    /// Publish an event to typed subscribers and `subscribe_all` listeners.
    ///
    /// Never blocks and never fails: having no subscribers is normal. If the
    /// payload cannot be serialized to JSON, the error is logged and only the
    /// typed subscribers receive the event (no envelope is emitted).
    pub fn publish<E: Event>(&self, event: E) {
        // Envelope first (borrows `event`), then move the event into the typed channel.
        match serde_json::to_value(&event) {
            Ok(payload) => {
                // Err only means "no receivers".
                let _ = self.inner.all.send(Envelope {
                    topic: E::TOPIC,
                    at: self.inner.clock.now(),
                    payload,
                    audience: event.audience(),
                });
            }
            Err(error) => {
                tracing::error!(topic = E::TOPIC, %error, "event payload is not serializable; skipping envelope");
            }
        }
        if let Some(sender) = self.typed_sender::<E>(false) {
            let _ = sender.send(event);
        }
    }

    /// Subscribe to one event type. Only events published after this call are seen.
    pub fn subscribe<E: Event>(&self) -> broadcast::Receiver<E> {
        self.typed_sender::<E>(true).map_or_else(
            || broadcast::channel(self.capacity::<E>()).1,
            |s| s.subscribe(),
        )
    }

    /// Subscribe to every event as a JSON [`Envelope`].
    pub fn subscribe_all(&self) -> broadcast::Receiver<Envelope> {
        self.inner.all.subscribe()
    }

    fn capacity<E: Event>(&self) -> usize {
        self.inner.capacity.max(E::MIN_CAPACITY)
    }

    /// Fetch (optionally creating) the sender for `E`, cloned out so the lock
    /// is released before use.
    fn typed_sender<E: Event>(&self, create: bool) -> Option<broadcast::Sender<E>> {
        let key = TypeId::of::<E>();
        // A poisoned lock only means another thread panicked mid-insert; the map is still valid.
        let read = |m: &HashMap<TypeId, Box<dyn Any + Send + Sync>>| {
            m.get(&key)
                .and_then(|b| b.downcast_ref::<broadcast::Sender<E>>())
                .cloned()
        };
        if let Some(s) = read(
            &self
                .inner
                .typed
                .read()
                .unwrap_or_else(std::sync::PoisonError::into_inner),
        ) {
            return Some(s);
        }
        if !create {
            return None;
        }
        let mut map = self
            .inner
            .typed
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(s) = read(&map) {
            return Some(s);
        }
        let (sender, _) = broadcast::channel::<E>(self.capacity::<E>());
        map.insert(key, Box::new(sender.clone()));
        Some(sender)
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, reason = "tests may unwrap")]
    use super::*;
    use chrono::TimeZone;
    use serde::Serialize;
    use tokio::sync::broadcast::error::{RecvError, TryRecvError};

    #[derive(Debug, Clone, PartialEq, Serialize)]
    struct A(u32);
    impl Event for A {
        const TOPIC: &'static str = "test.a";
    }

    #[derive(Debug, Clone, PartialEq, Serialize)]
    struct B {
        name: String,
    }
    impl Event for B {
        const TOPIC: &'static str = "test.b";
    }

    #[tokio::test]
    async fn typed_subscriber_receives_only_its_topic() {
        let bus = EventBus::new(8);
        let mut rx_a = bus.subscribe::<A>();
        bus.publish(B { name: "x".into() });
        bus.publish(A(1));
        assert_eq!(rx_a.recv().await.unwrap(), A(1));
        assert!(matches!(rx_a.try_recv(), Err(TryRecvError::Empty)));
    }

    #[tokio::test]
    async fn subscribe_all_receives_envelopes_with_topic_and_payload() {
        let t = Utc.with_ymd_and_hms(2026, 1, 2, 3, 4, 5).unwrap();
        let bus = EventBus::with_clock(8, Arc::new(mydia_core::clock::FixedClock::new(t)));
        let mut all = bus.subscribe_all();
        bus.publish(A(7));
        bus.publish(B { name: "n".into() });
        let e1 = all.recv().await.unwrap();
        assert_eq!(e1.topic, "test.a");
        assert_eq!(e1.at, t);
        assert_eq!(e1.payload, serde_json::json!(7));
        let e2 = all.recv().await.unwrap();
        assert_eq!(e2.topic, "test.b");
        assert_eq!(e2.payload, serde_json::json!({"name": "n"}));
        assert_eq!(serde_json::to_value(&e2).unwrap()["topic"], "test.b");
    }

    #[derive(Debug, Clone, Serialize)]
    struct Private(Uuid);
    impl Event for Private {
        const TOPIC: &'static str = "test.private";
        fn audience(&self) -> Audience {
            Audience::UserOrMinRole(self.0, Role::Admin)
        }
    }

    #[tokio::test]
    async fn envelope_carries_the_audience_but_does_not_serialize_it() {
        let bus = EventBus::new(8);
        let mut all = bus.subscribe_all();
        bus.publish(A(1));
        let id = Uuid::new_v4();
        bus.publish(Private(id));
        assert_eq!(all.recv().await.unwrap().audience, Audience::Everyone);
        let private = all.recv().await.unwrap();
        assert_eq!(private.audience, Audience::UserOrMinRole(id, Role::Admin));
        let json = serde_json::to_value(&private).unwrap();
        assert!(json.get("audience").is_none(), "{json}");
    }

    #[test]
    fn publish_without_subscribers_is_ok() {
        let bus = EventBus::new(4);
        bus.publish(A(1));
        let _ = bus.subscribe::<B>();
        bus.publish(B { name: "x".into() });
    }

    #[tokio::test]
    async fn lagging_subscriber_gets_lagged_error_not_a_panic() {
        let bus = EventBus::new(2);
        let mut rx = bus.subscribe::<A>();
        for i in 0..5 {
            bus.publish(A(i));
        }
        assert!(matches!(rx.recv().await, Err(RecvError::Lagged(_))));
        assert_eq!(rx.recv().await.unwrap(), A(3));
    }

    #[derive(Debug, Clone, PartialEq, Serialize)]
    struct Bursty(u32);
    impl Event for Bursty {
        const TOPIC: &'static str = "test.bursty";
        const MIN_CAPACITY: usize = 8;
    }

    #[tokio::test]
    async fn min_capacity_raises_a_types_channel_above_the_bus_capacity() {
        let bus = EventBus::new(2);
        let mut rx = bus.subscribe::<Bursty>();
        for i in 0..8 {
            bus.publish(Bursty(i));
        }
        for i in 0..8 {
            assert_eq!(rx.recv().await.unwrap(), Bursty(i));
        }
    }

    #[tokio::test]
    async fn clones_share_one_bus() {
        let bus = EventBus::new(4);
        let mut rx = bus.subscribe::<A>();
        bus.clone().publish(A(9));
        assert_eq!(rx.recv().await.unwrap(), A(9));
    }
}

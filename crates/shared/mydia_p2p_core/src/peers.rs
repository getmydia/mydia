//! Which peers this host is connected to, and what its app has been told.

use iroh::{endpoint::Connection, EndpointId};
use std::collections::HashMap;

use crate::{Event, PeerConnectionType};

/// Identifies one connection for the life of its [`Peers`].
///
/// Deliberately not `Connection::stable_id()`, which iroh promises only for
/// the connection's own lifetime: a reused one would let a dead connection
/// evict a live one. A counter cannot collide.
pub(crate) type ConnectionId = u64;

/// What [`Peers`] needs of a connection, so its rules can be tested without a
/// live endpoint.
pub(crate) trait Link: Clone {
    fn is_open(&self) -> bool;
    fn connection_type(&self) -> PeerConnectionType;
}

impl Link for Connection {
    fn is_open(&self) -> bool {
        self.close_reason().is_none()
    }

    fn connection_type(&self) -> PeerConnectionType {
        PeerConnectionType::from_connection(self)
    }
}

struct Peer<C> {
    /// Every connection the peer holds, oldest first. A peer is routinely
    /// connected more than once: production has seen one open eight in 100ms.
    connections: Vec<(ConnectionId, C)>,
    /// The type the app was last told, by `Connected` or
    /// `ConnectionTypeChanged`.
    announced: PeerConnectionType,
}

/// The newest connection that is still open. One that closed stays listed
/// until its task ends, and a request issued right after a close must not pick
/// it.
fn newest_open<C: Link>(connections: &[(ConnectionId, C)]) -> Option<&(ConnectionId, C)> {
    connections.iter().rev().find(|(_, conn)| conn.is_open())
}

/// Every live connection, by peer. Each change returns the event the app is
/// to be told, so the events and the state cannot disagree.
pub(crate) struct Peers<C> {
    next_id: ConnectionId,
    peers: HashMap<EndpointId, Peer<C>>,
}

impl<C> Default for Peers<C> {
    fn default() -> Self {
        Self {
            next_id: 0,
            peers: HashMap::new(),
        }
    }
}

impl<C: Link> Peers<C> {
    /// Record a new connection, which becomes the peer's current one.
    pub(crate) fn insert(&mut self, id: EndpointId, conn: C) -> (ConnectionId, Event) {
        self.next_id += 1;
        let connection_type = conn.connection_type();
        let peer = self.peers.entry(id).or_insert_with(|| Peer {
            connections: Vec::new(),
            announced: connection_type,
        });
        peer.connections.push((self.next_id, conn));
        peer.announced = connection_type;
        let event = Event::Connected {
            peer_id: id.to_string(),
            connection_type,
        };
        (self.next_id, event)
    }

    /// Forget a connection that closed. The peer is announced gone only once
    /// nothing of its is left; until then the app may need the type of the
    /// connection that took over.
    pub(crate) fn remove(&mut self, id: EndpointId, connection: ConnectionId) -> Option<Event> {
        let peer = self.peers.get_mut(&id)?;
        peer.connections.retain(|(other, _)| *other != connection);
        if peer.connections.is_empty() {
            self.peers.remove(&id);
            return Some(Event::Disconnected(id.to_string()));
        }
        self.recheck(id)
    }

    /// The change to announce, if the peer's current connection no longer has
    /// the type the app was last told.
    ///
    /// Always reads the current connection, whichever one prompted the check:
    /// in production, a connection the peer had already replaced lost its
    /// direct path as it died and overwrote the live one's type with `Relay`,
    /// and the server then transcoded every file for a peer it reached
    /// directly. A connection between two paths has no type to report yet.
    pub(crate) fn recheck(&mut self, id: EndpointId) -> Option<Event> {
        let peer = self.peers.get_mut(&id)?;
        let connection_type = newest_open(&peer.connections)?.1.connection_type();
        if connection_type == PeerConnectionType::None || connection_type == peer.announced {
            return None;
        }
        peer.announced = connection_type;
        Some(Event::ConnectionTypeChanged {
            peer_id: id.to_string(),
            connection_type,
        })
    }

    /// The connection to talk to a peer on: its newest open one.
    pub(crate) fn current(&self, id: EndpointId) -> Option<C> {
        newest_open(&self.peers.get(&id)?.connections).map(|(_, conn)| conn.clone())
    }

    /// The type of the most recent connection to any peer.
    pub(crate) fn newest_type(&self) -> PeerConnectionType {
        self.peers
            .values()
            .filter_map(|peer| newest_open(&peer.connections))
            .max_by_key(|(id, _)| *id)
            .map_or(PeerConnectionType::None, |(_, conn)| conn.connection_type())
    }

    pub(crate) fn len(&self) -> usize {
        self.peers.len()
    }

    pub(crate) fn clear(&mut self) {
        self.peers.clear();
    }

    /// Every connection one peer holds.
    #[cfg(test)]
    pub(crate) fn connections(&self, id: EndpointId) -> Vec<C> {
        self.peers.get(&id).map_or_else(Vec::new, |peer| {
            peer.connections.iter().map(|(_, c)| c.clone()).collect()
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{Arc, Mutex};
    use PeerConnectionType::{Direct, None as Unknown, Relay};

    /// A connection whose state the test sets.
    #[derive(Clone)]
    struct Fake(Arc<Mutex<(bool, PeerConnectionType)>>);

    impl Fake {
        fn new(connection_type: PeerConnectionType) -> Self {
            Self(Arc::new(Mutex::new((true, connection_type))))
        }

        fn close(&self) {
            self.0.lock().unwrap().0 = false;
        }

        fn moves_to(&self, connection_type: PeerConnectionType) {
            self.0.lock().unwrap().1 = connection_type;
        }

        fn is(&self, other: &Self) -> bool {
            Arc::ptr_eq(&self.0, &other.0)
        }
    }

    impl Link for Fake {
        fn is_open(&self) -> bool {
            self.0.lock().unwrap().0
        }

        fn connection_type(&self) -> PeerConnectionType {
            self.0.lock().unwrap().1
        }
    }

    fn peer() -> EndpointId {
        iroh::SecretKey::generate().public()
    }

    fn changed_to(event: Option<Event>) -> Option<PeerConnectionType> {
        match event {
            Some(Event::ConnectionTypeChanged {
                connection_type, ..
            }) => Some(connection_type),
            None => None,
            Some(other) => panic!("unexpected event {other:?}"),
        }
    }

    #[test]
    fn the_newest_open_connection_is_current() {
        let (mut peers, id) = (Peers::default(), peer());
        let (old, new) = (Fake::new(Relay), Fake::new(Direct));
        peers.insert(id, old.clone());
        peers.insert(id, new.clone());
        assert!(peers.current(id).unwrap().is(&new));

        // Closed but not yet removed: the older one takes over at once.
        new.close();
        assert!(peers.current(id).unwrap().is(&old));
        old.close();
        assert!(peers.current(id).is_none());
    }

    /// The production sequence: a player relaunch opens a second connection
    /// while the first is still dying, and the first one's path changes must
    /// not be announced as the peer's.
    #[test]
    fn the_announced_type_follows_the_current_connection() {
        let (mut peers, id) = (Peers::default(), peer());
        let (old, new) = (Fake::new(Direct), Fake::new(Direct));
        let (_, _) = peers.insert(id, old.clone());
        let (new_id, _) = peers.insert(id, new.clone());

        old.moves_to(Relay);
        assert_eq!(changed_to(peers.recheck(id)), None);

        // The current one closing hands over to the older one's type.
        new.close();
        assert_eq!(changed_to(peers.remove(id, new_id)), Some(Relay));
    }

    #[test]
    fn a_type_is_announced_once_per_change() {
        let (mut peers, id) = (Peers::default(), peer());
        let conn = Fake::new(Relay);
        peers.insert(id, conn.clone());
        assert_eq!(changed_to(peers.recheck(id)), None);

        conn.moves_to(Direct);
        assert_eq!(changed_to(peers.recheck(id)), Some(Direct));
        assert_eq!(changed_to(peers.recheck(id)), None);

        // Between two paths: nothing to say until one is selected.
        conn.moves_to(Unknown);
        assert_eq!(changed_to(peers.recheck(id)), None);
        conn.moves_to(Relay);
        assert_eq!(changed_to(peers.recheck(id)), Some(Relay));
    }

    #[test]
    fn a_peer_is_gone_only_with_its_last_connection() {
        let (mut peers, id) = (Peers::default(), peer());
        let (first, _) = peers.insert(id, Fake::new(Direct));
        let (second, _) = peers.insert(id, Fake::new(Direct));
        assert!(peers.remove(id, second).is_none());
        assert_eq!(peers.len(), 1);
        assert!(matches!(
            peers.remove(id, first),
            Some(Event::Disconnected(gone)) if gone == id.to_string()
        ));
        assert_eq!(peers.len(), 0);
    }
}

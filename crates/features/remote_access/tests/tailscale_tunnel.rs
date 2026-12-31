//! The patch in `vendor/ts_tunnel`, checked on the crate the server is built
//! with, so that a bump of the `tailscale` crates cannot lose it unnoticed.

use std::time::Instant;

use ts_tunnel::{Endpoint, NodeKeyPair, PeerConfig, PeerId, Psk};

/// A client without a confirmed path sends its handshake over UDP and through
/// a relay. The second copy must not replace the session of the first.
#[test]
fn a_handshake_that_arrives_twice_keeps_its_session() {
    let now = Instant::now();
    let (client_key, server_key) = (NodeKeyPair::random(), NodeKeyPair::random());
    let peer = PeerId(1);
    let mut client = Endpoint::new(client_key.clone());
    let mut server = Endpoint::new(server_key.clone());
    client.upsert_peer(PeerConfig::new(peer, server_key.public, Psk::default()));
    server.upsert_peer(PeerConfig::new(peer, client_key.public, Psk::default()));

    let request = b"hello".as_slice();
    let mut sent = client.send(now, [(peer, vec![request.into()])]);
    let initiation = sent.to_peers.remove(&peer).expect("an initiation");
    let twice = initiation.iter().chain(&initiation).cloned();
    let mut answered = server.recv(now, twice);
    let responses = answered.to_peers.remove(&peer).expect("a response");
    let mut confirmed = client.recv(now, responses);
    let data = confirmed.to_peers.remove(&peer).expect("the queued packet");

    let received = server.recv(now, data);
    let packets = received.to_local.get(&peer).expect("the packet arrives");
    assert_eq!(packets.len(), 1);
    assert_eq!(packets[0].as_ref(), request);
}

//! Helpers for the tests of every crate (feature `test-support`).

use std::net::{Ipv4Addr, SocketAddr};

/// A loopback address that refuses connections for as long as the test process
/// lives.
///
/// Binding port 0 and dropping the listener gives an address that refuses only
/// until some other socket is handed the same port, and every test running at
/// the same time asks for ports. Here the socket stays bound and never listens:
/// connections are refused, and the system gives the port to nobody else.
///
/// On Linux a server that the test starts on this very port can still take it,
/// when it sets `SO_REUSEADDR` as servers do, and the port stays reserved while
/// that server is down.
///
/// # Panics
///
/// When the system has no port left.
#[must_use]
#[expect(clippy::expect_used, reason = "test support")]
pub fn refused_addr() -> SocketAddr {
    let socket = tokio::net::TcpSocket::new_v4().expect("a socket");
    #[cfg(target_os = "linux")]
    socket.set_reuseaddr(true).expect("SO_REUSEADDR");
    socket
        .bind((Ipv4Addr::LOCALHOST, 0).into())
        .expect("a free port");
    let addr = socket.local_addr().expect("the bound address");
    std::mem::forget(socket);
    addr
}

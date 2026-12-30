//! Helpers for the tests of every crate (feature `test-support`).

use std::net::{Ipv4Addr, SocketAddr, TcpListener, TcpStream};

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
/// macOS drops a connection to such a socket instead of refusing it, and the
/// caller waits for a timeout. There the port belongs to one end of an open
/// connection: it is just as taken, and anyone else who connects is refused.
///
/// # Panics
///
/// When the system has no port left.
#[must_use]
pub fn refused_addr() -> SocketAddr {
    if cfg!(target_os = "macos") {
        connected_addr()
    } else {
        bound_addr()
    }
}

#[expect(clippy::expect_used, reason = "test support")]
fn bound_addr() -> SocketAddr {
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

/// The near end of a connection that stays open as long as the process.
#[expect(clippy::expect_used, reason = "test support")]
fn connected_addr() -> SocketAddr {
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).expect("a free port");
    let near = listener
        .local_addr()
        .and_then(TcpStream::connect)
        .expect("a connection");
    let (far, _) = listener.accept().expect("its other end");
    let addr = near.local_addr().expect("the bound address");
    std::mem::forget((near, far));
    addr
}

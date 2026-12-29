//! `mydia_core::test_support`.

use std::collections::HashSet;
use std::io::ErrorKind;
use std::net::{TcpListener, TcpStream};

use mydia_core::test_support::refused_addr;

#[test]
fn a_refused_address_refuses_and_is_given_to_nobody() {
    let refused: Vec<_> = (0..50).map(|_| refused_addr()).collect();
    let listeners: Vec<_> = (0..500)
        .map(|_| TcpListener::bind("127.0.0.1:0").unwrap())
        .collect();
    let taken: HashSet<_> = listeners.iter().map(|l| l.local_addr().unwrap()).collect();
    for addr in refused {
        assert!(!taken.contains(&addr), "{addr} was handed out again");
        let error = TcpStream::connect(addr).unwrap_err();
        assert_eq!(error.kind(), ErrorKind::ConnectionRefused);
    }
}

/// As the relay's tests start their own Redis on one. The standard library sets
/// `SO_REUSEADDR` on a listener.
#[cfg(target_os = "linux")]
#[test]
fn a_server_can_take_the_address_and_leaves_it_reserved() {
    let addr = refused_addr();
    for _ in 0..2 {
        let server = TcpListener::bind(addr).unwrap();
        TcpStream::connect(addr).unwrap();
        drop(server);
        let error = TcpStream::connect(addr).unwrap_err();
        assert_eq!(error.kind(), ErrorKind::ConnectionRefused);
    }
}

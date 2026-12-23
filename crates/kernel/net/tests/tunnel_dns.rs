//! Where a destination's name is looked up, against a fake of gluetun's
//! loopback proxy with its resolver behind it.
#![allow(
    clippy::unwrap_used,
    clippy::panic,
    reason = "test: a setup failure or an unexpected result must fail the test"
)]

use std::collections::HashMap;
use std::net::{IpAddr, SocketAddr};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use mydia_config::{LoadOptions, load};
use mydia_db::Backend;
use mydia_db::harness::TestDb;
use mydia_net::gate::{AddressPolicy, GateError, Target, parse_url};
use mydia_net::{Client, Egress, vpn};
use simple_dns::rdata::RData;
use simple_dns::{CLASS, Name, Packet, PacketFlag, RCODE, ResourceRecord};
use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::Notify;

use crate::VpnState;

const AUTH: &str = "Basic bGFudGVybjpodXNo";

/// What the resolver behind the fake proxy does with a query.
#[derive(Clone)]
enum Dns {
    /// The addresses of any name, each under its own record type.
    Answers(Vec<IpAddr>),
    Fails(RCODE),
    /// Never answers.
    Silent,
    /// Closes the connection.
    Closes,
    /// Nothing listens: the proxy answers CONNECT with a 503.
    Absent,
}

#[derive(Default)]
struct Seen {
    /// The CONNECT requests, as they arrived.
    connects: Mutex<Vec<String>>,
    /// `name TYPE` for every query.
    queries: Mutex<Vec<String>>,
    asked: Notify,
}

impl Seen {
    fn connects(&self) -> Vec<String> {
        self.connects.lock().unwrap().clone()
    }

    fn queries(&self) -> Vec<String> {
        self.queries.lock().unwrap().clone()
    }
}

async fn gluetun(dns: Dns) -> (u16, Arc<Seen>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let seen = Arc::new(Seen::default());
    let log = Arc::clone(&seen);
    tokio::spawn(async move {
        loop {
            let (connection, _) = listener.accept().await.unwrap();
            tokio::spawn(tunnel(connection, dns.clone(), Arc::clone(&log)));
        }
    });
    (port, seen)
}

async fn tunnel(mut connection: TcpStream, dns: Dns, seen: Arc<Seen>) {
    let mut head = Vec::new();
    while !head.ends_with(b"\r\n\r\n") {
        head.push(connection.read_u8().await.unwrap());
    }
    let head = String::from_utf8(head).unwrap();
    seen.connects.lock().unwrap().push(head);
    if matches!(dns, Dns::Absent) {
        let refusal = b"HTTP/1.1 503 Service Unavailable\r\nContent-Length: 0\r\n\r\n";
        connection.write_all(refusal).await.unwrap();
        return;
    }
    let accepted = b"HTTP/1.1 200 OK\r\nDate: Tue, 22 Dec 2026 17:43:57 GMT\r\n\r\n";
    connection.write_all(accepted).await.unwrap();
    while let Ok(length) = connection.read_u16().await {
        let mut query = vec![0; usize::from(length)];
        connection.read_exact(&mut query).await.unwrap();
        let query = Packet::parse(&query).unwrap();
        let question = &query.questions[0];
        let asked = format!("{} {:?}", question.qname, question.qtype);
        seen.queries.lock().unwrap().push(asked);
        seen.asked.notify_one();
        let mut reply = Packet::new_reply(query.id());
        reply.set_flags(PacketFlag::RECURSION_AVAILABLE);
        reply.questions.push(question.clone());
        match &dns {
            Dns::Answers(ips) => {
                for ip in ips {
                    let record = ResourceRecord::new(
                        Name::new("alias.lantern.test").unwrap(),
                        CLASS::IN,
                        60,
                        match ip {
                            IpAddr::V4(ip) => RData::A((*ip).into()),
                            IpAddr::V6(ip) => RData::AAAA((*ip).into()),
                        },
                    );
                    if record.match_qtype(question.qtype) {
                        reply.answers.push(record);
                    }
                }
            }
            Dns::Fails(rcode) => *reply.rcode_mut() = *rcode,
            Dns::Silent => continue,
            Dns::Closes | Dns::Absent => return,
        }
        let reply = reply.build_bytes_vec().unwrap();
        let length = u16::try_from(reply.len()).unwrap();
        connection.write_u16(length).await.unwrap();
        connection.write_all(&reply).await.unwrap();
    }
}

/// An indexers client whose proxy is the built-in VPN on `port`, plus `env`.
async fn vpn_client(port: u16, env: &[(&str, &str)]) -> Client {
    let db = TestDb::migrated(Backend::Sqlite).await;
    let port = port.to_string();
    let env: HashMap<_, _> = [
        ("MYDIA_PROXY_TARGET", "vpn"),
        ("MYDIA_VPN_SERVICE_PROVIDER", "mullvad"),
        ("MYDIA_VPN_PROXY_PORT", &port),
    ]
    .iter()
    .chain(env)
    .map(|(name, value)| ((*name).to_owned(), (*value).to_owned()))
    .collect();
    let opts = LoadOptions {
        config_file: PathBuf::from("/nonexistent/mydia-config.yml"),
        env,
    };
    Client::for_category(Egress::Indexers, &load(&opts, db.db()).await.unwrap())
}

async fn vpn_up() -> VpnState {
    let state = VpnState::down().await;
    let headers = vec![("proxy-authorization".to_owned(), AUTH.to_owned())];
    vpn::put_state(true, headers, None);
    state
}

async fn resolve(client: &Client, url: &str) -> Result<Target, GateError> {
    client
        .resolve(&parse_url(url).unwrap(), AddressPolicy::PublicOnly)
        .await
}

fn ips(texts: &[&str]) -> Vec<IpAddr> {
    texts.iter().map(|text| text.parse().unwrap()).collect()
}

/// `error` is the tunnel lookup's own. A system lookup of the same name fails
/// too, but says `could not resolve`.
fn assert_tunnel_failed(result: &Result<Target, GateError>) {
    let Err(GateError::Unresolvable(message)) = result else {
        panic!("{result:?}");
    };
    assert!(
        message.starts_with("the VPN's resolver did not answer for lantern.invalid: "),
        "{message}"
    );
}

// The names end in `.invalid`, which no system resolver answers for.

#[tokio::test]
async fn a_name_that_goes_through_the_vpn_is_looked_up_there() {
    let _vpn = vpn_up().await;
    let (port, seen) = gluetun(Dns::Answers(ips(&["2606:4700::1", "8.8.8.8"]))).await;
    let client = vpn_client(port, &[]).await;
    let target = resolve(&client, "https://lantern.invalid/a?b=1")
        .await
        .unwrap();
    assert_eq!(target.addr, SocketAddr::from(([8, 8, 8, 8], 443)));
    assert_eq!(target.host, "lantern.invalid");
    assert_eq!(target.url.as_str(), "https://lantern.invalid/a?b=1");
    assert_eq!(
        seen.queries(),
        ["lantern.invalid TYPE(A)", "lantern.invalid TYPE(AAAA)"]
    );
    // The resolver's address as the proxy sees it, inside the namespace.
    let connects = seen.connects();
    assert_eq!(connects.len(), 1);
    assert!(connects[0].starts_with("CONNECT 127.0.0.1:53 HTTP/1.1\r\n"));
    assert!(connects[0].contains(&format!("\r\nproxy-authorization: {AUTH}\r\n")));

    // One address family is enough.
    let (port, _) = gluetun(Dns::Answers(ips(&["2606:4700::1"]))).await;
    let client = vpn_client(port, &[]).await;
    let target = resolve(&client, "http://lantern.invalid./").await.unwrap();
    assert_eq!(target.addr, "[2606:4700::1]:80".parse().unwrap());
}

#[tokio::test]
async fn a_private_answer_from_the_vpn_is_blocked() {
    let _vpn = vpn_up().await;
    for answers in [&["10.0.0.5"][..], &["8.8.8.8", "fd00::5"]] {
        let (port, seen) = gluetun(Dns::Answers(ips(answers))).await;
        let client = vpn_client(port, &[]).await;
        let result = resolve(&client, "http://lantern.invalid/").await;
        assert!(matches!(result, Err(GateError::Blocked(_))), "{result:?}");
        assert_eq!(seen.queries().len(), 2);
    }
}

#[tokio::test]
async fn a_dead_vpn_resolver_fails_without_a_system_lookup() {
    let _vpn = vpn_up().await;
    for dns in [Dns::Absent, Dns::Closes] {
        let (port, seen) = gluetun(dns).await;
        let client = vpn_client(port, &[]).await;
        assert_tunnel_failed(&resolve(&client, "http://lantern.invalid/").await);
        assert_eq!(seen.connects().len(), 1);
    }

    let closed = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = closed.local_addr().unwrap().port();
    drop(closed);
    let client = vpn_client(port, &[]).await;
    assert_tunnel_failed(&resolve(&client, "http://lantern.invalid/").await);

    let (port, seen) = gluetun(Dns::Silent).await;
    let client = vpn_client(port, &[]).await;
    let (result, ()) = tokio::join!(resolve(&client, "http://lantern.invalid/"), async {
        seen.asked.notified().await;
        // Leaves only the lookup's own time limit to wait for.
        tokio::time::pause();
    });
    assert_tunnel_failed(&result);
}

#[tokio::test]
async fn a_name_the_vpn_resolver_does_not_know_is_unresolvable() {
    let _vpn = vpn_up().await;
    for rcode in [RCODE::NoError, RCODE::NameError, RCODE::ServerFailure] {
        let (port, seen) = gluetun(Dns::Fails(rcode)).await;
        let client = vpn_client(port, &[]).await;
        let result = resolve(&client, "http://lantern.invalid/").await;
        let expected = "no addresses for lantern.invalid".to_owned();
        assert_eq!(result.unwrap_err(), GateError::Unresolvable(expected));
        assert_eq!(seen.queries().len(), 2);
    }
}

#[tokio::test]
async fn nothing_is_looked_up_while_the_vpn_is_down() {
    let _vpn = VpnState::down().await;
    let (port, seen) = gluetun(Dns::Answers(ips(&["8.8.8.8"]))).await;
    let client = vpn_client(port, &[]).await;
    let result = resolve(&client, "http://lantern.invalid/").await;
    assert_eq!(
        result.unwrap_err(),
        GateError::Unresolvable("the outbound proxy is unavailable".to_owned())
    );
    assert!(seen.connects().is_empty());
}

#[tokio::test]
async fn a_request_that_skips_the_vpn_keeps_the_system_resolver() {
    let _vpn = vpn_up().await;
    let (port, seen) = gluetun(Dns::Answers(ips(&["8.8.8.8"]))).await;
    let url = format!("http://127.0.0.1:{port}");
    for client in [
        Client::direct(),
        vpn_client(port, &[("MYDIA_PROXY_INDEXERS", "false")]).await,
        vpn_client(port, &[("MYDIA_PROXY_BYPASS", "lantern.invalid")]).await,
        vpn_client(
            port,
            &[("MYDIA_PROXY_TARGET", "url"), ("MYDIA_PROXY_URL", &url)],
        )
        .await,
    ] {
        let result = resolve(&client, "http://lantern.invalid/").await;
        let Err(GateError::Unresolvable(message)) = &result else {
            panic!("{result:?}");
        };
        assert!(
            message.starts_with("could not resolve lantern.invalid: "),
            "{message}"
        );
    }
    // An address needs no lookup, through the VPN or not.
    let client = vpn_client(port, &[]).await;
    let target = resolve(&client, "http://1.1.1.1/").await.unwrap();
    assert_eq!(target.addr, SocketAddr::from(([1, 1, 1, 1], 80)));
    assert!(seen.connects().is_empty());
}

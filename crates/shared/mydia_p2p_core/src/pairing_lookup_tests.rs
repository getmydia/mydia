//! Against a lookup service and a DHT on loopback; nothing here reaches the
//! public ones.

#![expect(clippy::unwrap_used, reason = "test module")]

use super::*;
use iroh::endpoint::presets;
use iroh::RelayMode;
use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

const CODE: &str = "K7RPM2XW";

fn payload() -> ClaimPayload {
    ClaimPayload {
        node_addr: node_addr(1),
        instance_id: "3f1e9c1a-0000-4000-8000-000000000001".into(),
    }
}

/// The address of a server with `ips` IPv4 and as many IPv6 ones.
fn node_addr(ips: u16) -> String {
    let mut addr = EndpointAddr::new(SecretKey::from_bytes(&[7; 32]).public())
        .with_relay_url("https://relay.test".parse().unwrap());
    for n in 0..ips {
        addr = addr.with_ip_addr(format!("192.168.1.10:{}", 40000 + n).parse().unwrap());
        addr = addr.with_ip_addr(format!("[fd00::1]:{}", 40000 + n).parse().unwrap());
    }
    serde_json::to_string(&addr).unwrap()
}

type Records = Arc<Mutex<HashMap<String, Vec<u8>>>>;

/// The part of a pkarr relay the client uses: `PUT` and `GET /pkarr/<key>`.
async fn service() -> (String, Records) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}/pkarr", listener.local_addr().unwrap());
    let records = Records::default();
    let stored = records.clone();
    tokio::spawn(async move {
        while let Ok((mut stream, _)) = listener.accept().await {
            let stored = stored.clone();
            tokio::spawn(async move {
                let mut request = Vec::new();
                let (head_len, length) = loop {
                    if stream.read_buf(&mut request).await.unwrap() == 0 {
                        return;
                    }
                    if let Some(end) = request.windows(4).position(|w| w == b"\r\n\r\n") {
                        let head = String::from_utf8_lossy(&request[..end]).to_lowercase();
                        let length = head
                            .lines()
                            .find_map(|l| l.strip_prefix("content-length: "))
                            .map_or(0, |n| n.parse::<usize>().unwrap());
                        break (end + 4, length);
                    }
                };
                while request.len() < head_len + length {
                    if stream.read_buf(&mut request).await.unwrap() == 0 {
                        return;
                    }
                }
                let head = String::from_utf8_lossy(&request[..head_len]).into_owned();
                let mut words = head.split_whitespace();
                let (method, path) = (words.next().unwrap(), words.next().unwrap().to_owned());
                let answer = if method == "PUT" {
                    let body = request[head_len..].to_vec();
                    stored.lock().unwrap().insert(path, body);
                    Some(Vec::new())
                } else {
                    stored.lock().unwrap().get(&path).cloned()
                };
                let status = if answer.is_some() {
                    "200 OK"
                } else {
                    "404 Not Found"
                };
                let body = answer.unwrap_or_default();
                let head = format!(
                    "HTTP/1.1 {status}\r\ncontent-length: {}\r\nconnection: close\r\n\r\n",
                    body.len()
                );
                stream.write_all(head.as_bytes()).await.unwrap();
                stream.write_all(&body).await.unwrap();
            });
        }
    });
    (url, records)
}

/// A URL that refuses connections: port 1 needs privileges to listen on.
const NO_SERVICE: &str = "http://127.0.0.1:1/pkarr";

async fn lookup(url: &str, dht: Vec<String>) -> PairingLookup {
    let endpoint = Endpoint::builder(presets::Minimal)
        .relay_mode(RelayMode::Disabled)
        .bind()
        .await
        .unwrap();
    let mut lookup = PairingLookup::with_service(&endpoint, url).unwrap();
    lookup.dht_bootstrap = Some(dht);
    lookup
}

/// Entry points of a DHT that is not there.
fn no_dht() -> Vec<String> {
    vec!["127.0.0.1:1".to_owned()]
}

#[tokio::test]
async fn a_code_leads_to_its_server_through_the_lookup_service() {
    let (url, records) = service().await;
    let lookup = lookup(&url, no_dht()).await;
    lookup.publish(CODE, &payload()).await.unwrap();

    // As a person types it.
    assert_eq!(lookup.find("k7rp-m2xw").await.unwrap(), payload());

    // Nothing in the record tells an onlooker the code or the address.
    let records = records.lock().unwrap();
    let (path, record) = records.iter().next().unwrap();
    let text = String::from_utf8_lossy(record);
    assert!(!path.contains(CODE) && !text.contains(CODE));
    assert!(!text.contains("192.168"));
}

#[tokio::test]
async fn a_code_leads_to_its_server_through_the_dht_alone() {
    let dht = n0_mainline::Testnet::new(10).await.unwrap();
    let lookup = lookup(NO_SERVICE, dht.bootstrap.clone()).await;
    lookup.publish(CODE, &payload()).await.unwrap();
    assert_eq!(lookup.find(CODE).await.unwrap(), payload());
}

#[tokio::test]
async fn a_wrong_code_is_told_apart_from_no_network() {
    let (url, _) = service().await;
    let known = lookup(&url, no_dht()).await;
    assert_eq!(known.find(CODE).await, Err(LookupError::NotFound));

    let offline = lookup(NO_SERVICE, no_dht()).await;
    assert!(matches!(
        offline.find(CODE).await,
        Err(LookupError::Unavailable(_))
    ));
    assert!(offline.publish(CODE, &payload()).await.is_err());
}

#[tokio::test]
async fn short_codes_never_leave_the_machine() {
    let (url, records) = service().await;
    let lookup = lookup(&url, no_dht()).await;
    assert!(lookup.publish("K7RPM2", &payload()).await.is_err());
    assert_eq!(lookup.find("K7RPM2").await, Err(LookupError::NotFound));
    assert!(records.lock().unwrap().is_empty());
}

#[test]
fn a_record_belongs_to_one_day() {
    let day = RecordKeys::derive(CODE, 20_000).unwrap();
    let next = RecordKeys::derive(CODE, 20_001).unwrap();
    assert_ne!(day.index(), next.index());
    let packet = day.pack(&payload()).unwrap();
    assert_eq!(next.unpack(&packet), Err(PairingSealError::Open));
}

#[test]
fn a_server_with_many_addresses_keeps_the_ones_that_fit() {
    let keys = RecordKeys::derive(CODE, 20_000).unwrap();
    let big = ClaimPayload {
        node_addr: node_addr(20),
        ..payload()
    };
    let found = keys.unpack(&keys.pack(&big).unwrap()).unwrap();
    let addr: EndpointAddr = serde_json::from_str(&found.node_addr).unwrap();
    assert_eq!(addr.relay_urls().count(), 1);
    assert!(addr.ip_addrs().count() > 5);
    assert!(addr.ip_addrs().all(std::net::SocketAddr::is_ipv4));
}

#[test]
fn derivation_is_pinned() {
    // Regenerate deliberately and bump the salt and info strings if this ever
    // has to change. A silent change breaks every deployed client.
    let keys = RecordKeys::derive("K7RPM2XW", 20_000).unwrap();
    assert_eq!(
        keys.index(),
        "1am79b1buzsz3agkmxfbpyobecriojbz7iffupcojbracek9z5xo"
    );
}

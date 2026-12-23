//! Name lookups through the built-in VPN, so a name whose request the VPN
//! carries never reaches a resolver outside it.
//!
//! gluetun's resolver listens on port 53 of the loopback in the VPN's own
//! network namespace. The server runs outside it, where that address is
//! nothing, or the host's resolver. Of the ports forwarded into the namespace
//! one is gluetun's HTTP proxy, which connects from inside: a CONNECT through
//! it to `127.0.0.1:53` reaches the resolver, and DNS runs over TCP from there
//! (`dns-proxy` in `docker/vpn-netns-e2e.sh` checks that path).

use std::net::IpAddr;
use std::time::Duration;

use simple_dns::rdata::RData;
use simple_dns::{CLASS, Name, Packet, PacketFlag, Question, TYPE};
use tokio::io::{AsyncBufRead, AsyncBufReadExt as _, AsyncReadExt as _, AsyncWriteExt as _};
use tokio::io::{BufReader, Error};
use tokio::net::TcpStream;
use url::Url;

use crate::gate::GateError;
use crate::vpn;

/// gluetun's resolver, as its proxy reaches it.
const RESOLVER: &str = "127.0.0.1:53";

/// For the whole lookup.
const TIMEOUT: Duration = Duration::from_secs(10);

/// The most the proxy's answer to CONNECT may take.
const MAX_CONNECT_REPLY: u64 = 8 * 1024;

/// The IPv4 and IPv6 addresses of `host`, or an error when the VPN's resolver
/// has none or does not answer. The system resolver is never asked instead.
pub(crate) async fn lookup(proxy: &Url, host: &str) -> Result<Vec<IpAddr>, GateError> {
    let ips = tokio::time::timeout(TIMEOUT, ask(proxy, host))
        .await
        .unwrap_or_else(|_| Err(Error::other("timed out")))
        .map_err(|error| {
            GateError::Unresolvable(format!(
                "the VPN's resolver did not answer for {host}: {error}"
            ))
        })?;
    if ips.is_empty() {
        return Err(GateError::Unresolvable(format!("no addresses for {host}")));
    }
    Ok(ips)
}

async fn ask(proxy: &Url, host: &str) -> Result<Vec<IpAddr>, Error> {
    let name = Name::new(host.trim_end_matches('.')).map_err(Error::other)?;
    let mut resolver = connect(proxy).await?;
    let mut ips = Vec::new();
    for (id, kind) in [(1, TYPE::A), (2, TYPE::AAAA)] {
        let mut query = Packet::new_query(id);
        query.set_flags(PacketFlag::RECURSION_DESIRED);
        query.questions.push(Question::new(
            name.clone(),
            kind.into(),
            CLASS::IN.into(),
            false,
        ));
        let query = query.build_bytes_vec().map_err(Error::other)?;
        // Over TCP a message follows its length.
        let length = u16::try_from(query.len()).map_err(Error::other)?;
        let framed = [&length.to_be_bytes(), query.as_slice()].concat();
        resolver.write_all(&framed).await?;

        let mut reply = vec![0; usize::from(resolver.read_u16().await?)];
        resolver.read_exact(&mut reply).await?;
        let reply = Packet::parse(&reply).map_err(Error::other)?;
        if reply.id() != id || !reply.has_flags(PacketFlag::RESPONSE) {
            return Err(Error::other("not an answer to the query"));
        }
        // An error code comes without addresses, which is all that matters:
        // some resolvers fail AAAA for a name whose A they know.
        ips.extend(
            reply
                .answers
                .iter()
                .filter_map(|record| match &record.rdata {
                    RData::A(a) => Some(IpAddr::V4(a.address.into())),
                    RData::AAAA(aaaa) => Some(IpAddr::V6(aaaa.address.into())),
                    _ => None,
                }),
        );
    }
    Ok(ips)
}

/// A connection to the VPN's resolver through its proxy.
async fn connect(proxy: &Url) -> Result<BufReader<TcpStream>, Error> {
    let host = proxy.host_str().unwrap_or_default();
    let port = proxy.port_or_known_default().unwrap_or_default();
    let mut stream = BufReader::new(TcpStream::connect((host, port)).await?);
    let mut request = format!("CONNECT {RESOLVER} HTTP/1.1\r\nHost: {RESOLVER}\r\n");
    for (name, value) in vpn::proxy_headers() {
        request.extend([&name, ": ", &value, "\r\n"]);
    }
    request.push_str("\r\n");
    stream.write_all(request.as_bytes()).await?;

    let mut head = (&mut stream).take(MAX_CONNECT_REPLY);
    let status = line(&mut head).await?;
    let code = status.split(' ').nth(1).unwrap_or_default();
    if !status.starts_with("HTTP/1.") || code != "200" {
        return Err(Error::other(format!("the proxy answered {code:?}")));
    }
    while !line(&mut head).await?.is_empty() {}
    Ok(stream)
}

/// The next header line, without its line ending.
async fn line(head: &mut (impl AsyncBufRead + Unpin)) -> Result<String, Error> {
    let mut line = String::new();
    head.read_line(&mut line).await?;
    match line.strip_suffix('\n') {
        Some(text) => Ok(text.trim_end_matches('\r').to_owned()),
        None => Err(Error::other("the proxy closed the connection")),
    }
}

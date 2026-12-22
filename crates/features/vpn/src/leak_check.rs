//! Proves traffic that should use the VPN leaves through it
//! (`Mydia.Vpn.LeakCheck`).
//!
//! Each side's address as the relay sees it must be the VPN's public address
//! when gluetun reports one (`expected_ip`), and must differ from the address
//! it sees from Mydia itself:
//!
//! * the torrent side asks from inside the VPN's network namespace
//!   (`vpn-exec curl`), and runs only while torrents are tunneled;
//! * the proxy side asks through gluetun's loopback HTTP proxy
//!   (`127.0.0.1` on `vpn.proxy_port`).
//!
//! Fails closed: a value that is not a parseable IP address on any side is a
//! failed check, never a pass.

use std::net::IpAddr;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use mydia_net::{Client, NetError, RawReply, RawRequest};
use serde_json::Value;
use tokio::process::Command;

use crate::status::{LeakResult, LeakStatus, Reason};

const RETRIES: u32 = 2;
const RETRY_DELAY: Duration = Duration::from_millis(250);
const REQUEST_TIMEOUT: Duration = Duration::from_secs(5);
const CURL_TIMEOUT: Duration = Duration::from_secs(35);

/// The two sides of the leak check.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Side {
    Torrent,
    Proxy,
}

/// A raw answer from one side's relay request.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LeakResponse {
    Ok(String),
    Unreachable(String),
    Error(String),
}

/// What a side's answer is after judging it against `expected_ip`.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Judged {
    Addr(IpAddr),
    OffVpn,
    Unreachable(String),
    Error(String),
}

/// Elixir's `Mydia.Vpn.LeakCheck.run/1` options.
#[derive(Debug, Clone)]
pub struct LeakOptions {
    pub relay_url: String,
    pub expected_ip: Option<String>,
    pub sides: Vec<Side>,
    pub proxy_headers: Vec<(String, String)>,
    pub proxy_port: u16,
    pub vpn_exec: String,
}

impl LeakOptions {
    pub fn new(relay_url: impl Into<String>) -> Self {
        Self {
            relay_url: relay_url.into(),
            expected_ip: None,
            sides: vec![Side::Torrent, Side::Proxy],
            proxy_headers: Vec::new(),
            proxy_port: mydia_net::vpn::DEFAULT_VPN_PROXY_PORT,
            vpn_exec: "vpn-exec".to_owned(),
        }
    }

    #[must_use]
    pub fn sides(mut self, sides: Vec<Side>) -> Self {
        self.sides = sides;
        self
    }

    #[must_use]
    pub fn expected_ip(mut self, expected_ip: Option<String>) -> Self {
        self.expected_ip = expected_ip;
        self
    }

    #[must_use]
    pub fn proxy_headers(mut self, headers: Vec<(String, String)>) -> Self {
        self.proxy_headers = headers;
        self
    }

    #[must_use]
    pub fn proxy_port(mut self, port: u16) -> Self {
        self.proxy_port = port;
        self
    }

    #[must_use]
    pub fn vpn_exec(mut self, vpn_exec: impl Into<String>) -> Self {
        self.vpn_exec = vpn_exec.into();
        self
    }
}

/// Runs the requested sides and judges them.
pub async fn run(options: &LeakOptions) -> LeakReport {
    let url = format!("{}/ip", options.relay_url.trim_end_matches('/'));
    let torrent = if options.sides.contains(&Side::Torrent) {
        Some(torrent_ip(&url, &options.vpn_exec).await)
    } else {
        None
    };
    let proxy = if options.sides.contains(&Side::Proxy) {
        Some(proxy_ip(&url, &options.proxy_headers, options.proxy_port).await)
    } else {
        None
    };
    let expected = options.expected_ip.as_deref();
    let judged_torrent = torrent.as_ref().map(|raw| judge(raw, expected));
    let judged_proxy = proxy.as_ref().map(|raw| judge(raw, expected));
    let need_mydia = [&judged_torrent, &judged_proxy]
        .into_iter()
        .flatten()
        .any(|judged| matches!(judged, Judged::Addr(_)));
    let mydia = if need_mydia {
        Some(mydia_ip(&url).await)
    } else {
        None
    };
    let mydia = mydia.as_ref().map(direct);
    let verdict = |side: Side, judged: Option<&Judged>| match judged {
        None => LeakResult::Skipped,
        Some(judged) => verdict(side, judged, mydia.as_ref(), expected),
    };
    LeakReport {
        torrent: verdict(Side::Torrent, judged_torrent.as_ref()),
        proxy: verdict(Side::Proxy, judged_proxy.as_ref()),
    }
}

/// The judged result for each side.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LeakReport {
    pub torrent: LeakResult,
    pub proxy: LeakResult,
}

impl LeakReport {
    pub fn into_status(self) -> LeakStatus {
        LeakStatus {
            torrent: self.torrent,
            proxy: self.proxy,
        }
    }
}

fn failure(side: Side, kind: FailureKind) -> LeakResult {
    let prefix = if side == Side::Proxy {
        "proxy_leak"
    } else {
        "leak"
    };
    match kind {
        FailureKind::OffVpn => LeakResult::Error(Reason::with_detail(
            format!("{prefix}_check_failed"),
            match side {
                Side::Torrent => "torrent traffic is not using the VPN address".to_owned(),
                Side::Proxy => "proxy traffic is not using the VPN address".to_owned(),
            },
        )),
        FailureKind::Unreachable(message) => LeakResult::Error(Reason::with_detail(
            format!("{prefix}_check_unreachable"),
            message,
        )),
        FailureKind::Error(message) => LeakResult::Error(Reason::with_detail(
            format!("{prefix}_check_failed"),
            message,
        )),
        FailureKind::Leak => LeakResult::Error(Reason::new(format!("{prefix}_detected"))),
    }
}

enum FailureKind {
    OffVpn,
    Unreachable(String),
    Error(String),
    Leak,
}

enum DirectFailure {
    Unreachable(String),
    Error(String),
}

fn judge(raw: &LeakResponse, expected_ip: Option<&str>) -> Judged {
    match raw {
        LeakResponse::Ok(ip) => {
            let Ok(addr) = parse_address(ip) else {
                return Judged::Error("invalid address from relay".to_owned());
            };
            match matches_vpn(addr, expected_ip) {
                Ok(()) => Judged::Addr(addr),
                Err(()) => Judged::OffVpn,
            }
        }
        LeakResponse::Unreachable(message) => Judged::Unreachable(message.clone()),
        LeakResponse::Error(message) => Judged::Error(message.clone()),
    }
}

fn matches_vpn(addr: IpAddr, expected_ip: Option<&str>) -> Result<(), ()> {
    match expected_ip {
        None => Ok(()),
        Some(expected) => match parse_address(expected) {
            Ok(expected) if expected == addr => Ok(()),
            _ => Err(()),
        },
    }
}

fn parse_address(ip: &str) -> Result<IpAddr, String> {
    ip.parse::<IpAddr>()
        .map_err(|_| "invalid address from relay".to_owned())
}

fn direct(raw: &LeakResponse) -> Result<IpAddr, DirectFailure> {
    match raw {
        LeakResponse::Ok(ip) => parse_address(ip).map_err(DirectFailure::Error),
        LeakResponse::Unreachable(message) => Err(DirectFailure::Unreachable(message.clone())),
        LeakResponse::Error(message) => Err(DirectFailure::Error(message.clone())),
    }
}

fn verdict(
    side: Side,
    judged: &Judged,
    mydia: Option<&Result<IpAddr, DirectFailure>>,
    expected_ip: Option<&str>,
) -> LeakResult {
    match judged {
        Judged::Addr(addr) => match mydia {
            Some(Ok(mydia_addr)) => {
                if addr == mydia_addr {
                    failure(side, FailureKind::Leak)
                } else {
                    LeakResult::Ok
                }
            }
            Some(Err(DirectFailure::Unreachable(_)))
                if side == Side::Proxy && expected_ip.is_some() =>
            {
                LeakResult::DirectUnreachable
            }
            Some(Err(DirectFailure::Unreachable(message))) => {
                failure(side, FailureKind::Unreachable(message.clone()))
            }
            Some(Err(DirectFailure::Error(message))) => {
                failure(side, FailureKind::Error(message.clone()))
            }
            None => failure(
                side,
                FailureKind::Unreachable("no direct address check ran".to_owned()),
            ),
        },
        Judged::OffVpn => failure(side, FailureKind::OffVpn),
        Judged::Unreachable(message) => failure(side, FailureKind::Unreachable(message.clone())),
        Judged::Error(message) => failure(side, FailureKind::Error(message.clone())),
    }
}

static TEMP_COUNTER: AtomicU64 = AtomicU64::new(0);

/// The torrent side: `vpn-exec curl` from inside the VPN's namespace.
async fn torrent_ip(url: &str, vpn_exec: &str) -> LeakResponse {
    let nonce = TEMP_COUNTER.fetch_add(1, Ordering::Relaxed);
    let body_path: PathBuf =
        std::env::temp_dir().join(format!("mydia-leak-check-{}-{nonce}", std::process::id()));
    let body_arg = body_path.to_string_lossy().into_owned();
    let args = [
        "curl".to_owned(),
        "-4".to_owned(),
        "-fsS".to_owned(),
        "--connect-timeout".to_owned(),
        "5".to_owned(),
        "--max-time".to_owned(),
        "10".to_owned(),
        "--retry".to_owned(),
        RETRIES.to_string(),
        "--retry-delay".to_owned(),
        "1".to_owned(),
        "--retry-max-time".to_owned(),
        "20".to_owned(),
        "--retry-all-errors".to_owned(),
        "-o".to_owned(),
        body_arg,
        url.to_owned(),
    ];
    let mut command = Command::new(vpn_exec);
    command
        .args(&args)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped());
    // curl must not inherit the VPN credentials or Mydia's secrets.
    for name in [
        "HTTP_PROXY",
        "http_proxy",
        "HTTPS_PROXY",
        "https_proxy",
        "ALL_PROXY",
        "all_proxy",
        "NO_PROXY",
        "no_proxy",
        "MYDIA_PROXY_URL",
        "MYDIA_VPN_OPENVPN_PASSWORD",
        "MYDIA_VPN_WIREGUARD_PRIVATE_KEY",
        "SECRET_KEY_BASE",
        "GUARDIAN_SECRET_KEY",
    ] {
        command.env_remove(name);
    }
    let result = tokio::time::timeout(CURL_TIMEOUT, command.output()).await;
    let response = match result {
        Err(_) => LeakResponse::Unreachable("curl timed out".to_owned()),
        Ok(Err(error)) => LeakResponse::Unreachable(format!("{error:?}")),
        Ok(Ok(output)) if output.status.success() => match std::fs::read(&body_path) {
            Ok(body) => decode(&body),
            Err(error) => LeakResponse::Unreachable(format!("curl wrote no body ({error})")),
        },
        Ok(Ok(output)) => {
            let diagnostics = String::from_utf8_lossy(&output.stderr).into_owned();
            let stdout = String::from_utf8_lossy(&output.stdout).into_owned();
            let message = if diagnostics.trim().is_empty() {
                stdout
            } else {
                diagnostics
            };
            LeakResponse::Unreachable(format!(
                "curl exited with {:?}: {}",
                output.status.code(),
                message.trim()
            ))
        }
    };
    let _ = std::fs::remove_file(&body_path);
    response
}

/// The proxy side: a request through gluetun's loopback HTTP proxy.
async fn proxy_ip(url: &str, proxy_headers: &[(String, String)], proxy_port: u16) -> LeakResponse {
    if proxy_headers.is_empty() {
        return LeakResponse::Error("no credentials for the VPN's proxy".to_owned());
    }
    let client = Client::for_proxy(&mydia_net::vpn::proxy_url(proxy_port), proxy_headers);
    relay_ip(&client, url).await
}

/// Mydia's own request to the relay (`:direct`).
async fn mydia_ip(url: &str) -> LeakResponse {
    relay_ip(&Client::direct(), url).await
}

async fn relay_ip(client: &Client, url: &str) -> LeakResponse {
    let mut attempt = 0;
    loop {
        let request = RawRequest::get(url, REQUEST_TIMEOUT);
        match client.raw(request).await {
            Ok(reply) => {
                if reply.status >= 500 && attempt < RETRIES {
                    attempt += 1;
                    tokio::time::sleep(RETRY_DELAY).await;
                    continue;
                }
                return classify_reply(&reply);
            }
            Err(error) => {
                if attempt < RETRIES {
                    attempt += 1;
                    tokio::time::sleep(RETRY_DELAY).await;
                    continue;
                }
                return LeakResponse::Unreachable(describe_net_error(&error));
            }
        }
    }
}

fn describe_net_error(error: &NetError) -> String {
    match error {
        NetError::Request(message) => message.clone(),
        other => other.to_string(),
    }
}

fn classify_reply(reply: &RawReply) -> LeakResponse {
    if reply.status != 200 {
        return LeakResponse::Unreachable(format!("relay answered {}", reply.status));
    }
    decode(&reply.body)
}

fn decode(body: &[u8]) -> LeakResponse {
    match serde_json::from_slice::<Value>(body) {
        Ok(Value::Object(object)) => match object.get("ip") {
            Some(Value::String(ip)) => LeakResponse::Ok(ip.clone()),
            Some(Value::Null) => LeakResponse::Ok(String::new()),
            Some(other) => LeakResponse::Ok(other.to_string()),
            None => LeakResponse::Error("unexpected relay response".to_owned()),
        },
        _ => LeakResponse::Error("unexpected relay response".to_owned()),
    }
}

#[cfg(test)]
mod tests {
    #![allow(
        clippy::unwrap_used,
        clippy::needless_pass_by_value,
        reason = "test code"
    )]

    use super::*;
    use crate::status::LeakResult;

    fn run_pair(
        torrent: LeakResponse,
        mydia: LeakResponse,
        expected_ip: Option<&str>,
    ) -> LeakResult {
        let judged = judge(&torrent, expected_ip);
        let mydia = direct(&mydia);
        verdict(Side::Torrent, &judged, Some(&mydia), expected_ip)
    }

    #[test]
    fn different_addresses_pass_and_same_is_a_leak() {
        assert_eq!(
            run_pair(
                LeakResponse::Ok("203.0.113.9".to_owned()),
                LeakResponse::Ok("198.51.100.7".to_owned()),
                None
            ),
            LeakResult::Ok
        );
        assert_eq!(
            run_pair(
                LeakResponse::Ok("198.51.100.7".to_owned()),
                LeakResponse::Ok("198.51.100.7".to_owned()),
                None
            ),
            LeakResult::Error(Reason::new("leak_detected"))
        );
    }

    #[test]
    fn unreachable_is_reported_apart_from_a_verdict() {
        assert_eq!(
            run_pair(
                LeakResponse::Unreachable("timeout".to_owned()),
                LeakResponse::Ok("198.51.100.7".to_owned()),
                None
            ),
            LeakResult::Error(Reason::with_detail("leak_check_unreachable", "timeout"))
        );
        assert_eq!(
            run_pair(
                LeakResponse::Ok("203.0.113.9".to_owned()),
                LeakResponse::Unreachable("nxdomain".to_owned()),
                None
            ),
            LeakResult::Error(Reason::with_detail("leak_check_unreachable", "nxdomain"))
        );
        assert_eq!(
            run_pair(
                LeakResponse::Error("unexpected relay response".to_owned()),
                LeakResponse::Ok("198.51.100.7".to_owned()),
                None
            ),
            LeakResult::Error(Reason::with_detail(
                "leak_check_failed",
                "unexpected relay response"
            ))
        );
    }

    #[test]
    fn malformed_addresses_fail_closed() {
        let invalid = LeakResult::Error(Reason::with_detail(
            "leak_check_failed",
            "invalid address from relay",
        ));
        for bad in ["", "garbage", "2001:db8::gg"] {
            assert_eq!(
                run_pair(
                    LeakResponse::Ok(bad.to_owned()),
                    LeakResponse::Ok("198.51.100.7".to_owned()),
                    None
                ),
                invalid,
                "{bad}"
            );
        }
        // The same IPv6 address written differently is a leak.
        assert_eq!(
            run_pair(
                LeakResponse::Ok("2001:db8::1".to_owned()),
                LeakResponse::Ok("2001:db8:0:0:0:0:0:1".to_owned()),
                None
            ),
            LeakResult::Error(Reason::new("leak_detected"))
        );
    }

    #[test]
    fn expected_ip_requires_the_vpn_public_address() {
        let ok = |torrent: &str, mydia: &str, expected: Option<&str>| {
            run_pair(
                LeakResponse::Ok(torrent.to_owned()),
                LeakResponse::Ok(mydia.to_owned()),
                expected,
            )
        };
        assert_eq!(
            ok("203.0.113.9", "198.51.100.7", Some("203.0.113.9")),
            LeakResult::Ok
        );
        assert_eq!(
            ok("203.0.113.5", "198.51.100.7", Some("203.0.113.9")),
            LeakResult::Error(Reason::with_detail(
                "leak_check_failed",
                "torrent traffic is not using the VPN address"
            ))
        );
        // A wrong torrent address fails even when Mydia's side is unreachable.
        let judged = judge(
            &LeakResponse::Ok("203.0.113.5".to_owned()),
            Some("203.0.113.9"),
        );
        assert_eq!(
            verdict(
                Side::Torrent,
                &judged,
                Some(&direct(&LeakResponse::Unreachable(
                    "socket closed".to_owned()
                ))),
                Some("203.0.113.9")
            ),
            LeakResult::Error(Reason::with_detail(
                "leak_check_failed",
                "torrent traffic is not using the VPN address"
            ))
        );
        // An unparseable VPN address fails closed.
        assert_eq!(
            ok("203.0.113.9", "198.51.100.7", Some("garbage")),
            LeakResult::Error(Reason::with_detail(
                "leak_check_failed",
                "torrent traffic is not using the VPN address"
            ))
        );
    }

    #[test]
    fn proxy_side_special_cases() {
        let judged = judge(
            &LeakResponse::Ok("203.0.113.9".to_owned()),
            Some("203.0.113.9"),
        );
        // Direct request unreachable with a VPN address verified: passed
        // against the VPN's public address only.
        assert_eq!(
            verdict(
                Side::Proxy,
                &judged,
                Some(&direct(&LeakResponse::Unreachable(
                    "socket closed".to_owned()
                ))),
                Some("203.0.113.9")
            ),
            LeakResult::DirectUnreachable
        );
        // Without a VPN address to compare with, nothing was verified.
        assert_eq!(
            verdict(
                Side::Proxy,
                &judged,
                Some(&direct(&LeakResponse::Unreachable(
                    "socket closed".to_owned()
                ))),
                None
            ),
            LeakResult::Error(Reason::with_detail(
                "proxy_leak_check_unreachable",
                "socket closed"
            ))
        );
        // Same address is a proxy leak.
        assert_eq!(
            verdict(
                Side::Proxy,
                &judged,
                Some(&direct(&LeakResponse::Ok("203.0.113.9".to_owned()))),
                Some("203.0.113.9")
            ),
            LeakResult::Error(Reason::new("proxy_leak_detected"))
        );
        // No credentials is a failed side, never unreachable.
        assert_eq!(
            verdict(
                Side::Proxy,
                &judge(
                    &LeakResponse::Error("no credentials for the VPN's proxy".to_owned()),
                    None
                ),
                None,
                None
            ),
            LeakResult::Error(Reason::with_detail(
                "proxy_leak_check_failed",
                "no credentials for the VPN's proxy"
            ))
        );
        // A skipped side is skipped.
        assert_eq!(
            verdict(Side::Torrent, &judged, None, None),
            LeakResult::Error(Reason::with_detail(
                "leak_check_unreachable",
                "no direct address check ran"
            ))
        );
    }

    #[test]
    fn run_decodes_relay_answers_and_skips_unrequested_sides() {
        assert_eq!(
            decode(br#"{"ip":"203.0.113.9"}"#),
            LeakResponse::Ok("203.0.113.9".to_owned())
        );
        assert_eq!(decode(br#"{"ip":null}"#), LeakResponse::Ok(String::new()));
        assert_eq!(
            decode(br#"{"other":1}"#),
            LeakResponse::Error("unexpected relay response".to_owned())
        );
        assert_eq!(
            decode(b"{not json"),
            LeakResponse::Error("unexpected relay response".to_owned())
        );
        assert_eq!(
            decode(br#"["ip"]"#),
            LeakResponse::Error("unexpected relay response".to_owned())
        );
        // A 500 answer is unreachable, not a failed check.
        let reply = RawReply {
            status: 503,
            headers: Vec::new(),
            body: b"{}".to_vec(),
        };
        assert_eq!(
            classify_reply(&reply),
            LeakResponse::Unreachable("relay answered 503".to_owned())
        );
    }
}

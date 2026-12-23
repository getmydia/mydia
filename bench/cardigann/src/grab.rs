//! Which torrent a release's link leads to, without fetching its content.

use std::time::Duration;

use mydia_downloads::clients::torrent_hash::{extract_file, info_hash_from_url};
use mydia_net::{Client, NetError, RawRequest};
use url::Url;

use crate::metrics::Failure;

const TIMEOUT: Duration = Duration::from_mins(1);
const MAX_REDIRECTS: usize = 5;
const MAX_BYTES: usize = 10 * 1024 * 1024;

/// The info hash behind a magnet, a torrent file or a link that redirects to
/// one.
pub async fn info_hash(net: &Client, link: &str) -> Result<String, Failure> {
    let mut link = link.to_owned();
    for _ in 0..=MAX_REDIRECTS {
        if link.starts_with("magnet:") {
            return info_hash_from_url(&link)
                .ok_or_else(|| Failure::new("not_a_torrent", "a magnet without an info hash"));
        }
        let request = RawRequest::get(&link, TIMEOUT)
            .no_redirects()
            .max_bytes(MAX_BYTES);
        let reply = net
            .raw(request)
            .await
            .map_err(|error| net_failure(&error))?;
        match reply.status {
            200..=299 => return hash_of_file(&reply.body),
            300..=399 => {
                let target = reply.header("location").unwrap_or_default();
                link = Url::parse(&link)
                    .and_then(|base| base.join(target))
                    .map_err(|_| Failure::new("http", "a redirect to nowhere"))?
                    .into();
            }
            status => return Err(Failure::new("http", format!("HTTP {status}"))),
        }
    }
    Err(Failure::new(
        "too_many_redirects",
        format!("more than {MAX_REDIRECTS}"),
    ))
}

pub fn hash_of_file(torrent: &[u8]) -> Result<String, Failure> {
    extract_file(torrent, true)
        .map_err(|_| Failure::new("not_a_torrent", "the answer is no torrent file"))
}

pub(crate) fn net_failure(error: &NetError) -> Failure {
    let detail = error.to_string();
    let kind = match error {
        NetError::TooLarge(_) => "too_large",
        _ if detail.contains("timed out") => "timeout",
        _ => "unreachable",
    };
    Failure::new(kind, detail)
}

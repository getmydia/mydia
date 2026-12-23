//! `Mydia.Downloads.TorrentFetch`: turns a search result into the input a
//! download client accepts. Refuses banned info hashes, resolves Cardigann
//! `download:` blocks, fetches `.torrent`/NZB bodies through the indexers
//! egress client with scoped session cookies, follows redirects (including a
//! redirect to a `magnet:`), extracts a magnet from an HTML page, uses
//! `FlareSolverr` when the indexer asks for it, and enriches torrents with the
//! public trackers.

use std::sync::{Arc, LazyLock};
use std::time::Duration;

use mydia_indexers::download::{
    CardigannDownloadConfig, CardigannDownloadResolution, ResolvedDownload,
};
use mydia_indexers::model::SearchResult;
use mydia_indexers::service::IndexersService;
use mydia_net::{Client, Method, RawReply, RawRequest};
use regex::Regex;

use crate::blacklist::{BanOptions, normalize_indexer};
use crate::clients::torrent_hash;
use crate::error::DownloadsError;
use crate::model::{Protocol, TorrentInput};
use crate::service::Downloads;

const FETCH_TIMEOUT: Duration = Duration::from_secs(30);
const MAX_REDIRECTS: usize = 10;

/// The prepared input plus the protocol sniffed from a downloaded body
/// (`ClientSelection.prepare/2`'s `detected_type`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PreparedInput {
    pub input: TorrentInput,
    pub detected_type: Option<Protocol>,
}

enum Fetched {
    Magnet(String),
    File(Vec<u8>, Protocol),
}

enum RedirectTarget {
    Magnet(String),
    Http(String),
}

fn magnet_regexes() -> &'static [Regex] {
    static PATTERNS: LazyLock<Vec<Regex>> = LazyLock::new(|| {
        [
            r#"(?is)<a\b[^>]*\bhref\s*=\s*["']?\s*(magnet:[^"'\s>]+)"#,
            r#"(?is)\b(?:data-href|data-url)\s*=\s*["']?\s*(magnet:[^"'\s>]+)"#,
            r#"(?i)magnet:\?xt=urn:[a-zA-Z0-9]+:[a-zA-Z0-9]+[^"'\s<>]*"#,
        ]
        .into_iter()
        .filter_map(|pattern| Regex::new(pattern).ok())
        .collect()
    });
    &PATTERNS
}

fn extract_magnet_from_html(html: &str) -> Option<String> {
    let pattern_re = magnet_regexes();
    for (index, pattern) in pattern_re.iter().enumerate() {
        if index < 2 {
            if let Some(caps) = pattern.captures(html) {
                let raw = caps.get(1).map_or("", |m| m.as_str());
                let cleaned = raw.replace("&amp;", "&").trim().to_owned();
                if !cleaned.is_empty() {
                    return Some(cleaned);
                }
            }
        } else if let Some(found) = pattern.find(html) {
            let cleaned = found.as_str().replace("&amp;", "&").trim().to_owned();
            if !cleaned.is_empty() {
                return Some(cleaned);
            }
        }
    }
    None
}

fn classify_body(body: &[u8]) -> Result<Fetched, String> {
    if body.is_empty() {
        return Err("Empty response body".to_owned());
    }
    if body.starts_with(b"magnet:") {
        let magnet = String::from_utf8_lossy(body).trim().to_owned();
        return Ok(Fetched::Magnet(magnet));
    }
    if torrent_hash::valid_metainfo(body) {
        return Ok(Fetched::File(body.to_vec(), Protocol::Torrent));
    }
    let text = String::from_utf8_lossy(body);
    if text.contains("<?xml") && text.contains("nzb") {
        return Ok(Fetched::File(body.to_vec(), Protocol::Nzb));
    }
    if let Some(magnet) = extract_magnet_from_html(&text) {
        return Ok(Fetched::Magnet(magnet));
    }
    Err("Downloaded content was not a torrent, NZB, or magnet link".to_owned())
}

fn encode_url(url: &str) -> String {
    let Some(scheme_end) = url.find("://") else {
        return url.to_owned();
    };
    let after_scheme = &url[scheme_end + 3..];
    let path_start = after_scheme
        .find(['/', '?', '#'])
        .unwrap_or(after_scheme.len());
    if after_scheme.as_bytes().get(path_start) != Some(&b'/') {
        return url.to_owned();
    }
    let rest = &after_scheme[path_start..];
    let path_end = rest.find(['?', '#']).unwrap_or(rest.len());
    let path = &rest[..path_end];
    let encoded: String = path
        .split('/')
        .map(|segment| {
            let mut out = String::with_capacity(segment.len());
            for byte in segment.bytes() {
                let ch = byte as char;
                if ch.is_ascii_alphanumeric() || matches!(ch, '-' | '.' | '_' | '~' | '%') {
                    out.push(ch);
                } else {
                    use std::fmt::Write as _;
                    let _ = write!(out, "%{byte:02X}");
                }
            }
            out
        })
        .collect::<Vec<_>>()
        .join("/");
    format!(
        "{}{}{}{}",
        &url[..scheme_end + 3],
        &after_scheme[..path_start],
        encoded,
        &rest[path_end..]
    )
}

fn log_origin(url: &str) -> String {
    url::Url::parse(url).map_or_else(
        |_| "(unparseable URL)".to_owned(),
        |parsed| match parsed.host_str() {
            Some(host) => {
                let scheme = parsed.scheme();
                match parsed.port() {
                    Some(port) => format!("{scheme}://{host}:{port}"),
                    None => format!("{scheme}://{host}"),
                }
            }
            None => "(unparseable URL)".to_owned(),
        },
    )
}

fn cookie_header(cookies: &[String]) -> String {
    cookies
        .iter()
        .map(|cookie| cookie.split(';').next().unwrap_or(cookie).trim())
        .filter(|cookie| !cookie.is_empty())
        .collect::<Vec<_>>()
        .join("; ")
}

struct Fetcher {
    downloads: Downloads,
    indexers: Arc<IndexersService>,
    indexer_name: Option<String>,
    cookie_header: String,
    raw_cookies: Vec<String>,
    flaresolverr_enabled: bool,
}

impl Fetcher {
    async fn new(downloads: &Downloads, indexer_name: Option<&str>) -> Self {
        let indexers = downloads.indexers();
        let config = match indexer_name {
            Some(name) => match indexers.cardigann_download_config(name).await {
                Ok(Some(config)) => config,
                Ok(None) => CardigannDownloadConfig::default(),
                Err(error) => {
                    tracing::warn!(indexer = name, %error, "Could not read indexer download config");
                    CardigannDownloadConfig::default()
                }
            },
            None => CardigannDownloadConfig::default(),
        };
        let cookie_header = cookie_header(&config.cookies);
        Self {
            downloads: downloads.clone(),
            indexers,
            indexer_name: indexer_name.map(str::to_owned),
            cookie_header,
            raw_cookies: config.cookies,
            flaresolverr_enabled: config.flaresolverr_enabled,
        }
    }

    async fn allowed(&self, url: &str) -> bool {
        let Some(name) = self.indexer_name.as_deref() else {
            return false;
        };
        self.indexers
            .cardigann_download_credential_allowed(name, url)
            .await
            .unwrap_or(false)
    }

    async fn scoped_cookie_header(&self, url: &str) -> String {
        if self.cookie_header.is_empty() {
            return String::new();
        }
        if self.allowed(url).await {
            self.cookie_header.clone()
        } else {
            tracing::warn!(
                origin = %log_origin(url),
                indexer = ?self.indexer_name,
                "Withholding indexer session cookie from download: not a trusted origin"
            );
            String::new()
        }
    }

    fn net(&self) -> Client {
        self.downloads.indexer_net()
    }

    async fn prepare(&self, url: &str) -> Result<PreparedInput, DownloadsError> {
        if url.starts_with("magnet:") {
            return Ok(PreparedInput {
                input: TorrentInput::Magnet(torrent_hash::ensure_trackers(url)),
                detected_type: None,
            });
        }
        if url.starts_with("http://") || url.starts_with("https://") {
            let fetched = self.resolve_through_definition(url).await?;
            return Ok(Self::into_prepared(fetched));
        }
        Ok(PreparedInput {
            input: TorrentInput::Url(url.to_owned()),
            detected_type: None,
        })
    }

    fn into_prepared(fetched: Fetched) -> PreparedInput {
        match fetched {
            Fetched::Magnet(magnet) => PreparedInput {
                input: TorrentInput::Magnet(torrent_hash::ensure_trackers(&magnet)),
                detected_type: None,
            },
            Fetched::File(body, protocol) => {
                let body = if protocol == Protocol::Torrent {
                    torrent_hash::ensure_torrent_trackers(&body)
                } else {
                    body
                };
                PreparedInput {
                    input: TorrentInput::File(body),
                    detected_type: Some(protocol),
                }
            }
        }
    }

    async fn resolve_through_definition(&self, url: &str) -> Result<Fetched, DownloadsError> {
        if let Some(name) = self.indexer_name.as_deref() {
            match self.indexers.resolve_cardigann_download(name, url).await {
                Ok(CardigannDownloadResolution::NotApplicable) => {}
                Ok(CardigannDownloadResolution::Resolved(resolved)) => match resolved {
                    ResolvedDownload::Magnet(magnet) => {
                        tracing::info!(indexer = %name, "Resolved magnet via download block");
                        return Ok(Fetched::Magnet(magnet));
                    }
                    ResolvedDownload::Link(link) => {
                        tracing::info!(indexer = %name, "Resolved download link via download block");
                        return self.download_torrent_file(&link).await;
                    }
                    ResolvedDownload::Torrent(body) => {
                        return classify_body(&body).map_err(fetch_failed);
                    }
                },
                // The tracker refused, and fetching the link would ask it again.
                // Or it could not be asked, and the error says why.
                Ok(CardigannDownloadResolution::Failed(error)) => {
                    tracing::warn!(indexer = %name, %error, "Could not get the file with the Cardigann engine");
                    return Err(fetch_failed(error.to_string()));
                }
                Err(error) => {
                    tracing::warn!(
                        indexer = %name,
                        %error,
                        "Download block failed, falling back to fetching the link directly"
                    );
                }
            }
        }
        self.download_torrent_file(url).await
    }

    async fn download_torrent_file(&self, url: &str) -> Result<Fetched, DownloadsError> {
        tracing::info!("Downloading file from {}", log_origin(url));
        if self.flaresolverr_enabled {
            tracing::info!(indexer = ?self.indexer_name, "Using FlareSolverr for download");
            return self.download_via_flaresolverr(url).await;
        }
        self.download_direct(url).await
    }

    async fn download_via_flaresolverr(&self, url: &str) -> Result<Fetched, DownloadsError> {
        let cookies = if !self.raw_cookies.is_empty() && !self.allowed(url).await {
            tracing::warn!(
                origin = %log_origin(url),
                "Withholding indexer session cookies from FlareSolverr: not a trusted origin"
            );
            Vec::new()
        } else {
            self.raw_cookies.clone()
        };
        match self.indexers.flaresolverr_get(url, &cookies).await {
            Ok(body) => {
                tracing::info!(bytes = body.len(), "FlareSolverr downloaded file");
                classify_body(body.as_bytes()).map_err(fetch_failed)
            }
            Err(message) => {
                tracing::error!("FlareSolverr download failed: {message}");
                Err(fetch_failed(message))
            }
        }
    }

    async fn download_direct(&self, url: &str) -> Result<Fetched, DownloadsError> {
        let encoded_url = encode_url(url);
        let net = self.net();
        let final_target = self
            .follow_to_final_url(&net, &encoded_url, MAX_REDIRECTS)
            .await
            .map_err(fetch_failed)?;
        let final_url = match final_target {
            RedirectTarget::Magnet(magnet) => return Ok(Fetched::Magnet(magnet)),
            RedirectTarget::Http(final_url) => final_url,
        };
        let scoped_cookie = self.scoped_cookie_header(&final_url).await;
        let mut request = RawRequest::get(final_url, FETCH_TIMEOUT);
        if !scoped_cookie.is_empty() {
            request = request.header("Cookie", scoped_cookie).no_redirects();
        }
        let reply = net.raw(request).await.map_err(|error| {
            let message = format!("Connection error: {error}");
            tracing::error!("Failed to download torrent file: {message}");
            fetch_failed(message)
        })?;
        if reply.status == 200 {
            tracing::info!(bytes = reply.body.len(), "Successfully downloaded file");
            classify_body(&reply.body).map_err(|message| {
                tracing::error!("Failed to classify downloaded body: {message}");
                fetch_failed(message)
            })
        } else {
            let body_preview = if reply.body.is_empty() {
                "(empty body)".to_owned()
            } else {
                String::from_utf8_lossy(&reply.body)
                    .chars()
                    .take(1000)
                    .collect()
            };
            tracing::error!(
                "Failed to download torrent file: HTTP {}, response: {body_preview}",
                reply.status
            );
            Err(fetch_failed(format!(
                "HTTP {}: {body_preview}",
                reply.status
            )))
        }
    }

    async fn follow_to_final_url(
        &self,
        net: &Client,
        url: &str,
        redirects_remaining: usize,
    ) -> Result<RedirectTarget, String> {
        if redirects_remaining == 0 {
            tracing::error!(
                "Too many redirects when downloading from: {}",
                log_origin(url)
            );
            return Err("Too many redirects (maximum 10)".to_owned());
        }
        let cookie = self.scoped_cookie_header(url).await;
        let mut request =
            RawRequest::method(Method::Head, url.to_owned(), FETCH_TIMEOUT).no_redirects();
        if !cookie.is_empty() {
            request = request.header("Cookie", cookie);
        }
        let reply = match net.raw(request).await {
            Ok(reply) => reply,
            Err(error) => return Err(format!("Connection failed: {error}")),
        };
        match reply.status {
            301..=308 => {
                self.redirect_target(net, url, &reply, redirects_remaining)
                    .await
            }
            200 => Ok(RedirectTarget::Http(url.to_owned())),
            400..=599 => {
                tracing::debug!(
                    "HEAD returned {} during redirect check for URL: {}, retrying with GET",
                    reply.status,
                    log_origin(url)
                );
                self.follow_to_final_url_with_get(net, url, redirects_remaining)
                    .await
            }
            status => {
                let body_preview = if reply.body.is_empty() {
                    "(empty body)".to_owned()
                } else {
                    String::from_utf8_lossy(&reply.body)
                        .chars()
                        .take(500)
                        .collect()
                };
                tracing::error!(
                    "Unexpected HTTP status {status} during redirect check for URL: {}, response: {body_preview}",
                    log_origin(url)
                );
                Err(format!("Unexpected HTTP status: {status}"))
            }
        }
    }

    async fn redirect_target(
        &self,
        net: &Client,
        url: &str,
        reply: &RawReply,
        redirects_remaining: usize,
    ) -> Result<RedirectTarget, String> {
        let Some(location) = reply.header("location").map(str::to_owned) else {
            tracing::error!(
                "Redirect ({}) missing Location header for URL: {}",
                reply.status,
                log_origin(url)
            );
            return Err("Redirect missing Location header".to_owned());
        };
        if location.starts_with("magnet:") {
            return Ok(RedirectTarget::Magnet(location));
        }
        let resolved = url::Url::parse(url)
            .and_then(|base| base.join(&location))
            .map_or(location, |next| next.to_string());
        Box::pin(self.follow_to_final_url(net, &encode_url(&resolved), redirects_remaining - 1))
            .await
    }

    async fn follow_to_final_url_with_get(
        &self,
        net: &Client,
        url: &str,
        redirects_remaining: usize,
    ) -> Result<RedirectTarget, String> {
        let cookie = self.scoped_cookie_header(url).await;
        let mut request = RawRequest::get(url.to_owned(), FETCH_TIMEOUT).no_redirects();
        if !cookie.is_empty() {
            request = request.header("Cookie", cookie);
        }
        let reply = match net.raw(request).await {
            Ok(reply) => reply,
            Err(error) => return Err(format!("Connection failed: {error}")),
        };
        match reply.status {
            301..=308 => {
                self.redirect_target(net, url, &reply, redirects_remaining)
                    .await
            }
            200 => Ok(RedirectTarget::Http(url.to_owned())),
            status => {
                let body_preview = if reply.body.is_empty() {
                    "(empty body)".to_owned()
                } else {
                    String::from_utf8_lossy(&reply.body)
                        .chars()
                        .take(500)
                        .collect()
                };
                tracing::error!(
                    "Unexpected HTTP status {status} during GET redirect check for URL: {}, response: {body_preview}",
                    log_origin(url)
                );
                Err(format!("Unexpected HTTP status: {status}"))
            }
        }
    }
}

fn fetch_failed(message: impl Into<String>) -> DownloadsError {
    DownloadsError::unavailable(format!("download_failed: {}", message.into()))
}

impl Downloads {
    /// `TorrentFetch.prepare_torrent_input/2`: the input a download client
    /// should receive, fetched through the indexer egress client with the
    /// indexer's cookies/FlareSolverr settings.
    pub async fn prepare_torrent_input(
        &self,
        url: &str,
        indexer_name: Option<&str>,
    ) -> Result<PreparedInput, DownloadsError> {
        let fetcher = Fetcher::new(self, indexer_name).await;
        fetcher.prepare(url).await
    }

    /// `TorrentFetch.refuse_banned_info_hash/3`: automatic grabs refuse an
    /// input whose info hash is blacklisted, copying the ban onto the
    /// result's own key so the next search filters it.
    pub async fn refuse_banned_info_hash(
        &self,
        input: &TorrentInput,
        result: &SearchResult,
        enforce_blacklist: bool,
    ) -> Result<(), DownloadsError> {
        if !enforce_blacklist {
            return Ok(());
        }
        let Some(hash) = torrent_hash::prepared_info_hash(input) else {
            return Ok(());
        };
        let Some(ban) = self.active_blacklist_by_info_hash(&hash).await? else {
            return Ok(());
        };
        tracing::info!(
            indexer = %result.indexer,
            title = %result.title,
            info_hash = %hash,
            banned_indexer = %ban.indexer,
            "Blocked grab: infohash is blacklisted"
        );
        let fallback = crate::blacklist::fallback_guid(
            Some(result.indexer.as_str()),
            Some(result.title.as_str()),
            Some(result.size),
        );
        let guid = result
            .guid
            .as_deref()
            .filter(|guid| !guid.is_empty())
            .map_or_else(|| fallback.clone(), str::to_owned);
        let opts = BanOptions {
            expires_at: Some(ban.expires_at),
            info_hash: Some(hash),
            fallback_guid: Some(fallback),
            ..BanOptions::default()
        };
        if let Err(error) = self
            .add_blacklist(
                &normalize_indexer(&result.indexer),
                &guid,
                &result.title,
                &ban.failure_reason,
                &opts,
            )
            .await
        {
            tracing::warn!(
                indexer = %result.indexer,
                %error,
                "Could not record the ban under this indexer"
            );
        }
        Err(DownloadsError::conflict("blacklisted"))
    }
}

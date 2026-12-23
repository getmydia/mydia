//! The network of the Cardigann guest
//! (`Mydia.Indexers.Cardigann.Wasm.HostHttp`).
//!
//! Definitions fetched from the internet choose the URLs, so every request the
//! host itself makes passes `mydia_net::gate`. Behind an HTTP proxy the proxy
//! looks the name up again itself, so the check for private addresses covers
//! direct connections only.
//!
//! FlareSolverr's Chrome makes requests of its own, which do not pass the gate:
//! it gets a URL that passed, and its page is dropped unless the URL it ended on
//! passes too. Two things get past that. A tracker can redirect Chrome to the
//! operator's network, and Chrome sends that request even though the guest never
//! sees the answer. And a tracker whose name resolves to one address for the
//! check and another for Chrome (DNS rebinding) can have a page from that
//! network returned.
//!
//! Each request is a single exchange: the guest follows redirects itself. It
//! sends the same headers and body again wherever a redirect or a link on a
//! page leads, for a download the tracker's cookies among them. Prowlarr does
//! the same, but there a person picked the tracker, while a feed can name any
//! link here. So a request to a site that is not the definition's own keeps
//! only the headers in [`PLAIN_HEADERS`], and one with a body is refused.
//! `FlareSolverr` is the exception: it belongs to the operator, and a challenged
//! request to the definition's own sites goes to it with its body, a login
//! form included, but without cookies.
//!
//! The same goes for the definition's own sites over plain http, where anyone
//! on the way can read along. The page itself is still asked for, because many
//! sites answer with a redirect to https, and there the credentials are sent.
//! FlareSolverr's clearance is a credential too.
//!
//! The host also keeps the definition's `requestDelay` and solves Cloudflare
//! challenges.
//!
//! Bodies, header values and URL paths and queries carry credentials. Only the
//! method, host and status of a request are logged.

use std::collections::HashSet;
use std::io::Read as _;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use async_trait::async_trait;
use axum::http::{HeaderName, HeaderValue};
use mydia_cardigann_engine::{Header, Host, HttpError, HttpReq, HttpResp, LogLevel};
use mydia_net::gate::{self, AddressPolicy, GateError, public_ip};
use mydia_net::{Client, Method, NetError, RawReply};
use tokio::time::{Instant, timeout, timeout_at};
use url::Url;

use crate::adapters::cardigann::{
    FlareSolverrOptions, cloudflare_challenge, now_seconds, rendered_response, throttle_definition,
};
use crate::adapters::newznab::retry_after_ms;
use crate::cardigann::flaresolverr::{self, FlareSolverrFailure, SolveRequest, SolvedResponse};
use crate::cardigann::scope;

/// What Prowlarr's own HTTP client allows a request. Slow trackers take 30 to
/// 50 seconds to answer. The limit is per send: a guest request that meets a
/// challenge sends twice, with a solve between, and only the caller's deadline
/// bounds the whole.
const REQUEST_TIMEOUT: Duration = Duration::from_secs(100);

/// The largest response body, compressed or not.
const MAX_BODY_BYTES: usize = 32 * 1024 * 1024;

/// The request headers any site may get, over plain http too. The others can carry credentials:
/// definitions put API keys in headers of their choice, and a `Referer` can be
/// a tracker URL with a passkey. `Content-Length` is the host's own.
const PLAIN_HEADERS: [&str; 6] = [
    "user-agent",
    "accept",
    "accept-language",
    "accept-encoding",
    "content-type",
    "content-length",
];

/// What a [`GuestHost`] needs to serve one call.
pub struct HostOptions {
    /// The indexers-category client.
    pub net: Client,
    /// `PublicOnly`, except in tests against a local server.
    pub policy: AddressPolicy,
    pub definition_id: String,
    pub request_delay_ms: Option<u64>,
    pub flaresolverr: FlareSolverrOptions,
    /// The `host:port` of every site that may see this definition's
    /// credentials (`scope::guest_origins`).
    pub trusted_origins: HashSet<String>,
    /// The definition's login path on each of its links. Empty when a request
    /// for it would not tell a login from a search.
    pub login_urls: Vec<Url>,
    /// Asking for one of them is the login itself, not a look at its form. The
    /// guest does not follow a redirect it is answered with: that is the last
    /// answer of such a login.
    pub login_by_get: bool,
    /// The definition has a login, of any kind.
    pub has_login: bool,
}

/// What the guest did about logging in, which it does on its own when an answer
/// looks logged out. It swallows how that went, so this follows its requests:
/// the one that failed the check, the login page, a captcha image, the form
/// and the redirects after it.
///
/// Once the login is accepted the guest always sends the search again, straight
/// after the submit's last answer: it never asks for `login.test.path` or a
/// landing page. A refusal ends the whole call instead. The guest calls a
/// login refused only on a 401 or when an `error:` selector of the definition
/// matches, so a wrong password that no selector recognises looks accepted
/// here, and the search comes back empty.
#[derive(Default, Clone, Copy, Debug, PartialEq, Eq)]
pub enum LoginStage {
    #[default]
    NotReached,
    /// The login page was asked for and redirects elsewhere.
    Asked,
    /// The tracker showed its login page.
    Shown,
    /// The login was sent, and its answer redirects elsewhere.
    Submitted,
    /// The login got its last answer. Refused, if this is where the call ends.
    Answered,
    /// The guest went on after the login.
    Accepted,
    /// Something failed other than by refusing a visitor who is not logged in,
    /// so the login says nothing about the session. The guest tries one after
    /// an outage or a rate limit too.
    Broken,
}

/// One request of the guest's and its answer.
struct Step {
    /// The answer to the request before this one, `None` for no answer.
    before: Option<u16>,
    to_login: bool,
    /// Could send the credentials, rather than ask for the form.
    submits: bool,
    status: Option<u16>,
    redirects: bool,
}

impl LoginStage {
    fn next(self, step: &Step) -> Self {
        let refused_at_worst =
            |status: Option<u16>| status.is_some_and(|s| s < 400 || s == 401 || s == 403);
        match self {
            // Without an earlier answer this is the search itself, on a tracker
            // that serves both from one URL.
            Self::NotReached if !step.to_login || step.before.is_none() => Self::NotReached,
            Self::NotReached if !refused_at_worst(step.before) => Self::Broken,
            // A `post` or `get` login has no page to ask for first.
            Self::NotReached | Self::Asked | Self::Shown if step.submits => step.submitted(),
            Self::NotReached | Self::Asked => match step.status {
                Some(..=399) if step.redirects => Self::Asked,
                Some(..=399) => Self::Shown,
                _ => Self::Broken,
            },
            // A captcha image. Whether the tracker can serve it or not, it asks
            // for one.
            Self::Shown if step.status.is_some() => Self::Shown,
            Self::Submitted => step.submitted(),
            // The guest goes on after a 403 too, but nobody was logged in.
            Self::Answered if step.before.is_some_and(|status| status >= 400) => Self::Broken,
            Self::Answered | Self::Accepted => Self::Accepted,
            Self::Shown | Self::Broken => Self::Broken,
        }
    }
}

impl Step {
    /// The stage after the login's own request or a redirect that follows it.
    fn submitted(&self) -> LoginStage {
        match self.status {
            Some(..=399) if self.redirects => LoginStage::Submitted,
            Some(..=399 | 401 | 403) => LoginStage::Answered,
            _ => LoginStage::Broken,
        }
    }
}

/// Whether the guest takes the answer for a redirect, as Prowlarr's
/// `HasHttpRedirect` does.
fn redirects(reply: &RawReply) -> bool {
    matches!(reply.status, 300..=303 | 307 | 308) || reply.header("refresh").is_some()
}

/// What the guest's requests came to, for the caller to explain a result the
/// guest only reports as empty or failed.
#[derive(Default, Clone, Debug, PartialEq, Eq)]
pub struct HostReport {
    /// Requests sent to the tracker, FlareSolverr's own fetches included.
    pub requests: u32,
    /// Time spent on requests, without the `requestDelay` waits.
    pub network: Duration,
    /// How far the guest got with logging in.
    pub login: LoginStage,
    /// An unsolved Cloudflare challenge.
    pub challenged: bool,
    /// How the proxy failed, from the last exchange only.
    pub proxy_error: Option<String>,
    /// The host name of the last exchange, when it could not be looked up.
    pub unresolved_host: Option<String>,
    /// The last exchange was for an address Mydia does not connect to.
    pub refused_address: bool,
    /// The `host` or `host:port` that was not sent a body, which may only go to
    /// the definition's own sites. A later answer does not undo it, but an
    /// address refused later does: the last refusal is the one to report.
    pub refused_site: Option<String>,
    /// The `host` or `host:port` of the definition's own that was not sent
    /// credentials or a body, because it is not reached over https. Undone
    /// by a later request to one of its sites that may get them, as many send a
    /// visitor on from http to https, and by one that got no answer, which is
    /// the better reason.
    pub insecure_site: Option<String>,
    /// The tracker's last answer. `None` when the last exchange got none.
    pub last_status: Option<u16>,
    /// From a 429.
    pub retry_after_ms: Option<i64>,
}

/// Makes the guest's requests and keeps count of them.
///
/// The caller may drop a request at any point, so everything the report holds
/// is written before the wait it describes, or by a drop guard.
pub struct GuestHost {
    options: HostOptions,
    report: Mutex<HostReport>,
}

impl GuestHost {
    pub fn new(options: HostOptions) -> Arc<Self> {
        Arc::new(Self {
            options,
            report: Mutex::new(HostReport::default()),
        })
    }

    pub fn report(&self) -> HostReport {
        self.update(|report| report.clone())
    }

    fn update<T>(&self, change: impl FnOnce(&mut HostReport) -> T) -> T {
        change(&mut self.report.lock().unwrap_or_else(PoisonError::into_inner))
    }

    async fn exchange(&self, request: &Request) -> Result<RawReply, HttpError> {
        let reply = self.send(request).await?;
        if !is_challenge(&reply) {
            return Ok(reply);
        }
        // Set before the solve, which the caller's deadline can cut off.
        let challenged_before =
            self.update(|report| std::mem::replace(&mut report.challenged, true));
        let Some(solve) = request.for_flaresolverr().filter(|_| self.solves()) else {
            return Ok(reply);
        };

        let definition = &self.options.definition_id;
        let url = request.url.as_str();
        tracing::info!(%definition, "Cardigann met a Cloudflare challenge, using FlareSolverr");
        // A challenge despite a cached clearance means that clearance is stale.
        flaresolverr::clearance_delete(url);
        let solved = self.solve(solve).await?;
        self.check_final_url(&solved).await?;
        self.update(|report| report.challenged = challenged_before);

        // Without its clearance, repeating the request would meet the challenge
        // again.
        if !scope::cleartext(url) {
            flaresolverr::clearance_put(
                url,
                &solved.cookies,
                solved.user_agent.as_deref(),
                now_seconds(),
            );
            let repeated = self.send(request).await?;
            if !is_challenge(&repeated) {
                return Ok(repeated);
            }
            // The clearance did not carry over to a plain HTTP client. Caching
            // it would only cost every later request a doomed attempt.
            flaresolverr::clearance_delete(url);
        }
        let mut rendered = rendered_response(&solved);
        // They describe the tracker's answer, not the page Chrome rendered.
        drop_encoding_headers(&mut rendered);
        if is_challenge(&rendered) {
            self.update(|report| report.challenged = true);
        }
        Ok(rendered)
    }

    /// One request to the tracker, with the cached clearance for its host.
    async fn send(&self, request: &Request) -> Result<RawReply, HttpError> {
        let deadline = Instant::now() + REQUEST_TIMEOUT;
        let headers = self.headers(request)?;
        let gateway = &self.options.net;
        // Before the lookup, which refuses it too but as a name that does not
        // resolve.
        gateway
            .check_url(request.url.as_str())
            .map_err(|error| self.net_failure(gateway, request, &error))?;
        let target = timeout_at(deadline, gateway.resolve(&request.url, self.options.policy))
            .await
            .map_err(|_| timed_out())?
            .map_err(|error| self.gate_failure(&request.url, error))?;
        let direct;
        let net = if public_ip(target.addr.ip()) {
            gateway
        } else {
            direct = Client::direct();
            &direct
        };

        let left = deadline.saturating_duration_since(Instant::now());
        let mut outgoing = target
            .request(request.method, left)
            .max_bytes(MAX_BODY_BYTES);
        outgoing.headers.extend(headers);
        if let Some(body) = &request.body {
            outgoing = outgoing.raw_body(body.clone(), None);
        }

        self.update(|report| report.requests += 1);
        match net.raw(outgoing).await {
            Ok(reply) => {
                // Over plain http the proxy's own refusal arrives as an answer.
                if reply.status == 407
                    && let Some(message) =
                        net.describe_proxy_error(&request.url, &NetError::Status(407))
                {
                    self.update(|report| report.proxy_error = Some(message.clone()));
                    return Err(HttpError::Other(message));
                }
                inflate(reply)
            }
            Err(error) => {
                // The VPN went down after the check above: nothing was sent.
                if matches!(error, NetError::ProxyUnavailable) {
                    self.update(|report| report.requests -= 1);
                }
                Err(self.net_failure(net, request, &error))
            }
        }
    }

    /// The guest's headers, without what only the definition's own sites may
    /// see and only over https, plus the clearance cached for the host. Its user
    /// agent replaces the guest's, because Cloudflare binds one to the other. A
    /// clearance belongs to the host it was earned from, so it is added on any
    /// site.
    fn headers(&self, request: &Request) -> Result<Vec<(String, String)>, HttpError> {
        let mut headers = request.headers.clone();
        let cleartext = scope::cleartext(request.url.as_str());
        if !self.trusts(&request.url) {
            self.withhold_credentials(request, &mut headers)?;
        } else if cleartext {
            self.withhold_from_cleartext(request, &mut headers)?;
        }
        if self.solves()
            && !cleartext
            && let Some(clearance) =
                flaresolverr::clearance_lookup(request.url.as_str(), now_seconds())
        {
            if let Some(user_agent) = clearance.user_agent {
                headers.retain(|(name, _)| !name.eq_ignore_ascii_case("user-agent"));
                headers.push(("User-Agent".to_owned(), user_agent));
            }
            for (name, value) in clearance.cookies {
                fold_header(&mut headers, "Cookie", &format!("{name}={value}"));
            }
        }
        for (name, value) in &headers {
            if HeaderName::from_bytes(name.as_bytes()).is_err() {
                return Err(HttpError::Other("invalid request header name".to_owned()));
            }
            if HeaderValue::from_str(value).is_err() {
                return Err(HttpError::Other(format!(
                    "invalid value for the {name} request header"
                )));
            }
        }
        Ok(headers)
    }

    fn trusts(&self, url: &Url) -> bool {
        scope::allows(&self.options.trusted_origins, url.as_str())
    }

    fn withhold_credentials(
        &self,
        request: &Request,
        headers: &mut Vec<(String, String)>,
    ) -> Result<(), HttpError> {
        let definition = &self.options.definition_id;
        let origin = scope::origin_of(request.url.as_str()).unwrap_or_default();
        // A login form, or a search with a key in it.
        if request.has_body() {
            tracing::debug!(%definition, origin, "Refused to send a Cardigann form to another site");
            self.update(|report| {
                report.refused_site = Some(request.site());
                report.insecure_site = None;
            });
            return Err(HttpError::Blocked(
                "a request with a body may only go to the tracker's own sites".to_owned(),
            ));
        }
        if keep_plain(headers) {
            tracing::debug!(%definition, origin, "Cardigann credentials withheld from another site");
        }
        Ok(())
    }

    /// For one of the definition's own sites. What the tracker answers without
    /// its credentials looks like a refused login or an empty search, so the
    /// report names the site that was not given them.
    fn withhold_from_cleartext(
        &self,
        request: &Request,
        headers: &mut Vec<(String, String)>,
    ) -> Result<(), HttpError> {
        let options = &self.options;
        // A `get` login has the credentials in its address. Without known login
        // addresses any request could be one.
        let get_login = options.login_by_get && (request.to_login || options.login_urls.is_empty());
        let refused = request.has_body() || get_login;
        let withheld = keep_plain(headers);
        if refused || (options.has_login && (withheld || request.to_login)) {
            tracing::debug!(
                definition = %options.definition_id,
                origin = scope::origin_of(request.url.as_str()).unwrap_or_default(),
                "Cardigann credentials withheld from a site over plain http"
            );
            self.update(|report| {
                report.insecure_site = Some(request.site());
                report.refused_site = None;
            });
        }
        if refused {
            return Err(HttpError::Blocked(
                "credentials and bodies are only sent over https".to_owned(),
            ));
        }
        Ok(())
    }

    /// Whether this definition uses FlareSolverr and there is one to use.
    fn solves(&self) -> bool {
        let options = &self.options.flaresolverr;
        options.definition_enabled && options.settings.configured()
    }

    async fn solve(&self, request: SolveRequest<'_>) -> Result<SolvedResponse, HttpError> {
        let settings = &self.options.flaresolverr.settings;
        // FlareSolverr gets the bare request, never cookies. It fetches the
        // page from the tracker itself, also when nobody waits for it any more.
        let net = &self.options.net;
        let result = flaresolverr::solve_noting_dispatch(net, settings, request, None, || {
            self.update(|report| report.requests += 1);
        })
        .await;
        if matches!(result, Err(FlareSolverrFailure::Connection(_))) {
            self.update(|report| report.requests -= 1);
        }
        result.map_err(|failure| {
            // Chrome's errors can quote the URL it was opening.
            let message = redacted(&failure.message());
            tracing::warn!(
                definition = %self.options.definition_id,
                "FlareSolverr did not solve a Cardigann challenge: {message}"
            );
            HttpError::Other(message)
        })
    }

    /// Refuses a solve that ended on a page the guest could not have asked for:
    /// Chrome follows the tracker's redirects unchecked.
    async fn check_final_url(&self, solved: &SolvedResponse) -> Result<(), HttpError> {
        let dropped = |error: &GateError| {
            tracing::warn!(
                definition = %self.options.definition_id,
                "Dropped the page FlareSolverr ended on: {error}"
            );
        };
        let url = gate::parse_url(solved.url.as_deref().unwrap_or_default())
            .inspect_err(dropped)
            .map_err(|error| self.url_failure(error))?;
        let check = self.options.net.resolve(&url, self.options.policy);
        timeout(REQUEST_TIMEOUT, check)
            .await
            .map_err(|_| timed_out())?
            .inspect_err(dropped)
            .map_err(|error| self.gate_failure(&url, error))?;
        Ok(())
    }

    fn gate_failure(&self, url: &Url, error: GateError) -> HttpError {
        if matches!(error, GateError::Unresolvable(_)) {
            let host = url.host_str().map(str::to_owned);
            self.update(|report| report.unresolved_host = host);
        }
        self.url_failure(error)
    }

    fn url_failure(&self, error: GateError) -> HttpError {
        match error {
            GateError::InvalidUrl(message) | GateError::Blocked(message) => {
                self.update(|report| {
                    report.refused_site = None;
                    report.insecure_site = None;
                    report.refused_address = true;
                });
                HttpError::Blocked(message)
            }
            GateError::Unresolvable(message) => HttpError::Connect(message),
        }
    }

    fn net_failure(&self, net: &Client, request: &Request, error: &NetError) -> HttpError {
        let proxy_error = net.describe_proxy_error(&request.url, error);
        if proxy_error.is_some() {
            self.update(|report| report.proxy_error.clone_from(&proxy_error));
        }
        let NetError::Request(cause) = error else {
            return HttpError::Other(proxy_error.unwrap_or_else(|| error.to_string()));
        };
        let lower = cause.to_ascii_lowercase();
        if lower.contains("timed out") || lower.contains("timeout") {
            timed_out()
        } else if ["(connect)", "connection closed", "connection reset"]
            .iter()
            .any(|sign| lower.contains(sign))
        {
            HttpError::Connect(error.to_string())
        } else {
            HttpError::Other(error.to_string())
        }
    }
}

#[async_trait]
impl Host for GuestHost {
    async fn http_request(&self, req: HttpReq) -> Result<HttpResp, HttpError> {
        let before = self.update(|report| {
            report.proxy_error = None;
            report.unresolved_host = None;
            report.refused_address = false;
            report.last_status.take()
        });
        let definition = &self.options.definition_id;
        let request = Request::new(req, self)?;
        throttle_definition(definition, self.options.request_delay_ms).await;

        let timer = NetworkTimer {
            host: self,
            started: Instant::now(),
        };
        let result = self.exchange(&request).await;
        drop(timer);
        let status = result.as_ref().ok().map(|reply| reply.status);
        let step = Step {
            before,
            to_login: request.to_login,
            submits: self.options.login_by_get || matches!(request.method, Method::Post),
            status,
            redirects: !self.options.login_by_get && result.as_ref().is_ok_and(redirects),
        };
        self.update(|report| {
            report.last_status = status;
            let unanswered =
                matches!(&result, Err(error) if !matches!(error, HttpError::Blocked(_)));
            let sent = !scope::cleartext(request.url.as_str());
            if self.trusts(&request.url) && (sent || unanswered) {
                report.insecure_site = None;
            }
            report.login = report.login.next(&step);
        });

        let method = request.method_name;
        let host = request.url.host_str().unwrap_or_default();
        match &result {
            Ok(reply) => {
                tracing::debug!(%definition, method, host, status = reply.status, "Cardigann request");
                if reply.status == 429
                    && let Some(wait) = retry_after_ms(reply.header("retry-after"))
                {
                    let wait = i64::try_from(wait).unwrap_or(i64::MAX);
                    self.update(|report| report.retry_after_ms = Some(wait));
                }
            }
            Err(error) => {
                let failure = match error {
                    HttpError::Timeout(_) => "timeout",
                    HttpError::Connect(_) => "connect",
                    HttpError::Blocked(_) => "blocked",
                    HttpError::Other(_) => "other",
                };
                tracing::debug!(%definition, method, host, failure, "Cardigann request failed");
            }
        }
        result.map(|reply| HttpResp {
            status: reply.status,
            headers: reply
                .headers
                .into_iter()
                .map(|(name, value)| Header { name, value })
                .collect(),
            body: reply.body,
        })
    }

    /// The guest's own level is kept as a field: its text is written for
    /// Prowlarr's log and quotes tracker URLs, so it all goes out at debug.
    fn log(&self, level: LogLevel, message: &str) {
        tracing::debug!(
            definition = %self.options.definition_id,
            guest_level = ?level,
            "Cardigann guest: {}",
            redacted(message)
        );
    }
}

/// Adds the time since `started` when the exchange ends or is dropped.
struct NetworkTimer<'a> {
    host: &'a GuestHost,
    started: Instant,
}

impl Drop for NetworkTimer<'_> {
    fn drop(&mut self) {
        let elapsed = self.started.elapsed();
        self.host.update(|report| report.network += elapsed);
    }
}

/// A guest request that passed the checks on its method and URL.
struct Request {
    method: Method,
    method_name: &'static str,
    url: Url,
    /// For one of the definition's login addresses.
    to_login: bool,
    headers: Vec<(String, String)>,
    body: Option<Vec<u8>>,
}

impl Request {
    fn new(req: HttpReq, host: &GuestHost) -> Result<Self, HttpError> {
        let (method, method_name) = match req.method.to_ascii_uppercase().as_str() {
            "GET" => (Method::Get, "GET"),
            "HEAD" => (Method::Head, "HEAD"),
            "POST" => (Method::Post, "POST"),
            "PUT" => (Method::Put, "PUT"),
            "PATCH" => (Method::Patch, "PATCH"),
            "DELETE" => (Method::Delete, "DELETE"),
            "OPTIONS" => (Method::Options, "OPTIONS"),
            _ => return Err(HttpError::Other("unsupported HTTP method".to_owned())),
        };
        let url = gate::parse_url(&req.url).map_err(|error| host.url_failure(error))?;
        let mut headers = Vec::new();
        for Header { name, value } in &req.headers {
            // The gate sets Host from the URL it checked, and the HTTP client
            // sets the body's length: a guest's own could disagree with either.
            if ["host", "content-length", "transfer-encoding"]
                .iter()
                .any(|own| name.eq_ignore_ascii_case(own))
            {
                continue;
            }
            fold_header(&mut headers, name, value);
        }
        // The client leaves the length out of a request without a body, which
        // some servers answer with 411 when the method usually has one.
        if matches!(method, Method::Post | Method::Put | Method::Patch)
            && req.body.as_ref().is_none_or(Vec::is_empty)
        {
            headers.push(("Content-Length".to_owned(), "0".to_owned()));
        }
        let mut logins = host.options.login_urls.iter();
        Ok(Self {
            method,
            method_name,
            to_login: logins.any(|login| is_login(login, &url)),
            url,
            headers,
            body: req.body,
        })
    }

    fn has_body(&self) -> bool {
        self.body.as_ref().is_some_and(|body| !body.is_empty())
    }

    /// Where it goes, without the path and query, which carry passkeys.
    fn site(&self) -> String {
        let host = self.url.host_str().unwrap_or_default();
        match self.url.port() {
            Some(port) => format!("{host}:{port}"),
            None => host.to_owned(),
        }
    }

    /// The request as FlareSolverr can make it: a GET, or a POST of text.
    fn for_flaresolverr(&self) -> Option<SolveRequest<'_>> {
        let url = self.url.as_str();
        match self.method {
            Method::Get => Some(SolveRequest::Get { url }),
            Method::Post => Some(SolveRequest::Post {
                url,
                post_data: std::str::from_utf8(self.body.as_deref().unwrap_or_default()).ok()?,
            }),
            _ => None,
        }
    }
}

/// Drops all but [`PLAIN_HEADERS`], and says whether there were others.
fn keep_plain(headers: &mut Vec<(String, String)>) -> bool {
    let given = headers.len();
    headers.retain(|(name, _)| {
        let mut plain = PLAIN_HEADERS.iter();
        plain.any(|plain| name.eq_ignore_ascii_case(plain))
    });
    headers.len() < given
}

/// Adds a header, joining it to one of the same name if there is one.
fn fold_header(headers: &mut Vec<(String, String)>, name: &str, value: &str) {
    match headers
        .iter_mut()
        .find(|(existing, _)| existing.eq_ignore_ascii_case(name))
    {
        Some((_, existing)) if existing.is_empty() => value.clone_into(existing),
        Some((_, existing)) => {
            existing.push_str(if name.eq_ignore_ascii_case("cookie") {
                "; "
            } else {
                ", "
            });
            existing.push_str(value);
        }
        None => headers.push((name.to_owned(), value.to_owned())),
    }
}

/// Same scheme, host, port and path, with at least the login URL's own query:
/// trackers add to it (`login.php?returnto=`), and some tell the login from the
/// search by the query alone (`index.php?page=login`).
fn is_login(login: &Url, url: &Url) -> bool {
    login.scheme() == url.scheme()
        && login.host() == url.host()
        && login.port_or_known_default() == url.port_or_known_default()
        && login.path() == url.path()
        && login
            .query_pairs()
            .all(|pair| url.query_pairs().any(|given| given == pair))
}

fn is_challenge(reply: &RawReply) -> bool {
    cloudflare_challenge(reply.status, &String::from_utf8_lossy(&reply.body))
}

/// Unpacks a gzip body, as Prowlarr's own HTTP client does: some trackers
/// compress without being asked. Any other encoding, and a body that is not
/// valid gzip, passes through untouched.
fn inflate(mut reply: RawReply) -> Result<RawReply, HttpError> {
    let encodings: Vec<_> = reply
        .headers
        .iter()
        .filter(|(name, _)| name == "content-encoding")
        .map(|(_, value)| value.trim().to_ascii_lowercase())
        .collect();
    if !matches!(encodings.as_slice(), [one] if one == "gzip" || one == "x-gzip") {
        return Ok(reply);
    }
    let mut body = Vec::new();
    let read = flate2::read::GzDecoder::new(reply.body.as_slice())
        .take(MAX_BODY_BYTES as u64 + 1)
        .read_to_end(&mut body);
    if read.is_err() {
        return Ok(reply);
    }
    if body.len() > MAX_BODY_BYTES {
        return Err(HttpError::Other(
            NetError::TooLarge(MAX_BODY_BYTES).to_string(),
        ));
    }
    drop_encoding_headers(&mut reply);
    reply.body = body;
    Ok(reply)
}

fn drop_encoding_headers(reply: &mut RawReply) {
    reply
        .headers
        .retain(|(name, _)| name != "content-encoding" && name != "content-length");
}

fn timed_out() -> HttpError {
    HttpError::Timeout("connection or receive timed out".to_owned())
}

/// `text` without any word that could be part of a URL, whose path and query
/// carry passkeys. Picking the URLs out instead would miss the escaped,
/// percent-encoded and relative ones, and one with an `@` in its password.
fn redacted(text: &str) -> String {
    text.split_inclusive(char::is_whitespace)
        .map(|piece| {
            let word = piece.trim_end();
            if word.contains(['/', '\\', '?', '=', '%', '&']) {
                format!("[redacted]{}", &piece[word.len()..])
            } else {
                piece.to_owned()
            }
        })
        .collect()
}

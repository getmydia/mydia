//! Searches and grabs through a loaded engine
//! (`Mydia.Indexers.Cardigann.Wasm.Adapter`).

use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use mydia_cardigann_engine::{
    Call, CallError, DownloadPayload, EngineError, Guest, Query, Release,
};
use mydia_config::ConfigHandle;
use mydia_core::clock::Clock;
use mydia_db::Db;
use mydia_net::gate::AddressPolicy;
use mydia_net::{Client, Egress};
use serde::{Deserialize, Serialize};
use tokio::time::Instant;
use url::Url;
use utoipa::ToSchema;

use super::codec::{self, Cookies};
use super::host::{GuestHost, HostOptions, HostReport, LoginStage};
use super::slots::Slots;
use crate::adapters::SearchOptions;
use crate::adapters::cardigann::{FlareSolverrOptions, filter_results, search_candidates};
use crate::cardigann::session::{SessionManager, needs_login_error, parse_config};
use crate::cardigann::template::try_render;
use crate::cardigann::{ParsedDefinition, build_context, scope};
use crate::download::ResolvedDownload;
use crate::entities::cardigann_definitions;
use crate::error::IndexerError;
use crate::health::MAX_RETRY_AFTER_SECONDS;
use crate::model::SearchResult;

/// No mirror is started with less than this left: it could not answer in time,
/// and its timeout would hide why the one before it failed.
const MIN_ATTEMPT: Duration = Duration::from_secs(2);

/// Which Cardigann engine did something.
#[derive(
    Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Debug, Serialize, Deserialize, ToSchema,
)]
#[serde(rename_all = "lowercase")]
#[schema(as = CardigannEngineKind)]
pub enum EngineKind {
    Builtin,
    Prowlarr,
}

impl EngineKind {
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Builtin => "builtin",
            Self::Prowlarr => "prowlarr",
        }
    }
}

/// What one engine run did, successful or not.
#[derive(Debug)]
pub struct EngineRun<T> {
    pub engine: EngineKind,
    pub result: Result<T, IndexerError>,
    /// The mirror that answered after another one failed.
    pub promoted_link: Option<String>,
    /// The tracker wants FlareSolverr and this run did not use it.
    pub flaresolverr_required: bool,
    pub http_requests: Option<u32>,
    pub network_ms: Option<i64>,
    /// The longest wait a 429 asked for, at most a day.
    pub retry_after_ms: Option<i64>,
    /// Other calls held the engine until there was no time left. The tracker
    /// was not asked, so the error says nothing about it.
    pub never_started: bool,
}

pub struct EngineRequest<'a> {
    pub model: &'a cardigann_definitions::Model,
    pub parsed: &'a ParsedDefinition,
    pub deadline: Instant,
}

#[derive(Debug)]
pub enum GrabFailure {
    /// The engine broke, or was busy with other grabs until there was no time
    /// left. Another one may still get the file.
    Engine(String),
    /// The tracker refused or did not answer, so asking again would only send
    /// another request to it. Or Mydia could not ask it at all, which another
    /// engine does not change.
    Tracker(IndexerError),
}

/// A loaded engine, as the code that picks one sees it.
#[async_trait]
pub trait LoadedEngine: Send + Sync {
    async fn search(
        &self,
        req: EngineRequest<'_>,
        query: &str,
        opts: &SearchOptions,
    ) -> EngineRun<Vec<SearchResult>>;

    async fn download(
        &self,
        req: EngineRequest<'_>,
        url: &str,
    ) -> Result<ResolvedDownload, GrabFailure>;
}

pub struct ProwlarrAdapter {
    guest: Guest,
    db: Db,
    config: ConfigHandle,
    clock: Arc<dyn Clock>,
    policy: AddressPolicy,
    slots: Slots,
}

impl ProwlarrAdapter {
    pub fn new(guest: Guest, db: Db, config: ConfigHandle, clock: Arc<dyn Clock>) -> Self {
        Self {
            guest,
            db,
            config,
            clock,
            policy: AddressPolicy::PublicOnly,
            slots: Slots::process_wide(),
        }
    }

    /// Lets tests reach a tracker on this machine.
    #[doc(hidden)]
    #[must_use]
    pub fn with_address_policy(mut self, policy: AddressPolicy) -> Self {
        self.policy = policy;
        self
    }

    /// Keeps tests from waiting for each other's calls.
    #[doc(hidden)]
    #[must_use]
    pub fn with_slots(mut self, slots: Slots) -> Self {
        self.slots = slots;
        self
    }

    fn host(&self, req: &EngineRequest<'_>, net: &Client) -> Arc<GuestHost> {
        GuestHost::new(HostOptions {
            net: net.clone(),
            policy: self.policy,
            definition_id: req.parsed.id.clone(),
            request_delay_ms: req.parsed.request_delay_ms,
            flaresolverr: FlareSolverrOptions::for_definition(req.model, &self.config),
            trusted_origins: scope::guest_origins(req.parsed, &parse_config(req.model)),
            login_urls: login_urls(req),
            login_by_get: login_by_get(req),
            has_login: req.parsed.login.is_some(),
        })
    }

    async fn run_search(
        &self,
        req: &EngineRequest<'_>,
        query: &Query,
        tally: &mut Tally,
    ) -> Result<Answer, IndexerError> {
        check_login(req)?;
        let slot = self.slots.search(req.deadline).await;
        let _slot = slot.ok_or_else(codec::timed_out)?;
        let net = self.net();
        let sessions = SessionManager::new(&self.db, &net, self.clock.now());
        let model = req.model;
        let mut stored = stored_session(&sessions, model).await?;
        let mut retried = false;
        loop {
            if let Searched::Answered(answer) = self
                .search_mirrors(req, query, &stored, &sessions, &net, tally)
                .await?
            {
                return Ok(answer);
            }
            tracing::info!(
                indexer = %model.indexer_id,
                "The Cardigann login stopped for a captcha or 2FA code"
            );
            sessions.invalidate_session(model.id, &stored).await?;
            // Someone may have logged in from the Indexers page meanwhile. Their
            // session gets one search; after that it is as good as rejected.
            stored = sessions.park(model).await?;
            if retried {
                return Err(needs_login_error(&model.name));
            }
            retried = true;
        }
    }

    /// Prowlarr searches one site, and reports a failed request as an empty
    /// page. Mydia moves on to the definition's next link when that happens.
    ///
    /// There is one stored session for all links, and the next search starts
    /// with it on the active link, or else the first. So it is written for the
    /// link that will be that one: the first tried, even when its search failed
    /// after the login, and then the one that takes over. A login on a link
    /// between them is dropped.
    ///
    /// A login by hand goes to the first link tried too. So only that one can
    /// ask for a person or refuse the login; on another, either is one more
    /// failed link. The first link's failure is the one reported, since the
    /// others matter only because of it. A rate limit is the exception: it has
    /// to pause the indexer, whichever link asked for that.
    async fn search_mirrors(
        &self,
        req: &EngineRequest<'_>,
        query: &Query,
        sent: &[String],
        sessions: &SessionManager<'_>,
        net: &Client,
        tally: &mut Tally,
    ) -> Result<Searched, IndexerError> {
        let config = parse_config(req.model);
        let cookies = codec::stored_cookies(sent);
        let mut stored = sent.to_vec();
        let mut links: Vec<Option<String>> = mirrors(req).into_iter().map(Some).collect();
        if links.is_empty() {
            links.push(None);
        }
        let mut failure: Option<IndexerError> = None;
        for link in links {
            if req.deadline.saturating_duration_since(Instant::now()) < MIN_ATTEMPT {
                break;
            }
            let host = self.host(req, net);
            let call = Call {
                host: host.clone(),
                definition: &req.model.definition,
                settings: codec::guest_settings(&config, req.parsed, link.as_deref()),
                session: codec::session(&cookies),
                deadline: req.deadline,
            };
            let result = self.guest.search(call, query.clone()).await;
            let report = tally.add(host.report());
            let out = match result {
                Ok(out) => out,
                // The interface has this case, but the guest never uses it
                // today: a search swallows the captcha into an empty page.
                Err(CallError::Guest(EngineError::CaptchaRequired(_)))
                    if report.insecure_site.is_none() =>
                {
                    if failure.is_some() {
                        continue;
                    }
                    return Ok(Searched::LoginStopped);
                }
                Err(error) => {
                    tally.challenged |= is_cloudflare(&error);
                    log_engine_failure(req, &error);
                    return Err(reported(failure, codec::call_failure(&error, &report)));
                }
            };
            let after = codec::session_cookies(out.session);
            // The guest calls most answers to a login a success, a 429 with an
            // anonymous cookie included.
            let worth_storing = report.login == LoginStage::Accepted || !out.request_failed;
            if out.releases.is_empty() {
                // The tracker was not given what it asks a visitor for, so its
                // answer says nothing about the login or the search. A person
                // could not log in on this link either.
                if report.insecure_site.is_some() {
                    tracing::info!(
                        indexer = %req.model.indexer_id,
                        "A Cardigann mirror is not reached over https"
                    );
                    let error = codec::tracker_failure(out.failed_status, &report);
                    failure = Some(reported(failure, error));
                    continue;
                }
                let stopped = login_stopped(req.parsed, &report);
                let refused = !out.request_failed && login_refused(&report);
                if failure.is_some() && (stopped || refused) {
                    tracing::info!(
                        indexer = %req.model.indexer_id,
                        "Another Cardigann mirror wants a login"
                    );
                    continue;
                }
                if stopped {
                    return Ok(Searched::LoginStopped);
                }
                if refused {
                    return Err(IndexerError::AuthenticationFailed(
                        "Login failed".to_owned(),
                    ));
                }
                if out.request_failed {
                    tracing::info!(
                        indexer = %req.model.indexer_id,
                        status = out.failed_status,
                        "A Cardigann mirror failed"
                    );
                    if failure.is_none() && worth_storing {
                        save_session(sessions, req.model, &mut stored, &after).await;
                    }
                    let error = codec::tracker_failure(out.failed_status, &report);
                    failure = Some(reported(failure, error));
                    continue;
                }
            }
            if worth_storing {
                save_session(sessions, req.model, &mut stored, &after).await;
            }
            return Ok(Searched::Answered(Answer {
                releases: out.releases,
                promoted_link: link.filter(|_| failure.is_some()),
                challenged: report.challenged,
            }));
        }
        Err(failure.unwrap_or_else(codec::timed_out))
    }

    async fn run_download(
        &self,
        req: &EngineRequest<'_>,
        url: &str,
    ) -> Result<ResolvedDownload, GrabFailure> {
        check_login(req).map_err(GrabFailure::Tracker)?;
        // One that gets its turn too late to finish could reach the tracker and
        // still fail, and then nothing else may ask it.
        let latest = req.deadline.checked_sub(MIN_ATTEMPT);
        let slot = self.slots.grab(latest.unwrap_or(req.deadline)).await;
        let _slot =
            slot.ok_or_else(|| GrabFailure::Engine("other grabs held it for too long".to_owned()))?;
        let net = self.net();
        let sessions = SessionManager::new(&self.db, &net, self.clock.now());
        let stored = stored_session(&sessions, req.model).await;
        let mut stored = stored.map_err(|error| {
            tracing::warn!(
                indexer = %req.model.indexer_id,
                %error,
                "Could not read the Cardigann session for a grab"
            );
            GrabFailure::Tracker(IndexerError::Internal(
                "Could not read the stored login session. The tracker was not asked".to_owned(),
            ))
        })?;
        let host = self.host(req, &net);
        let mirror = mirrors(req).into_iter().next();
        let call = Call {
            host: host.clone(),
            definition: &req.model.definition,
            settings: codec::guest_settings(
                &parse_config(req.model),
                req.parsed,
                mirror.as_deref(),
            ),
            session: codec::session(&codec::stored_cookies(&stored)),
            deadline: req.deadline,
        };
        let out = match self.guest.download(call, url).await {
            Ok(out) => out,
            Err(error) => {
                log_engine_failure(req, &error);
                if let Some(reason) = engine_failure(&error) {
                    return Err(GrabFailure::Engine(reason));
                }
                let report = Tally::default().add(host.report());
                // Never used by the guest today: a login stopped in a download
                // would be a refused login.
                if matches!(error, CallError::Guest(EngineError::CaptchaRequired(_)))
                    && report.insecure_site.is_none()
                {
                    return Err(GrabFailure::Tracker(
                        park(&sessions, req.model, &stored).await,
                    ));
                }
                return Err(GrabFailure::Tracker(codec::call_failure(&error, &report)));
            }
        };
        let cookies = codec::session_cookies(out.session);
        save_session(&sessions, req.model, &mut stored, &cookies).await;
        Ok(match out.payload {
            DownloadPayload::Bytes(bytes) => ResolvedDownload::Torrent(bytes),
            DownloadPayload::Link(link) if link.starts_with("magnet:") => {
                ResolvedDownload::Magnet(link)
            }
            DownloadPayload::Link(link) => ResolvedDownload::Link(link),
        })
    }

    /// Built per call, so a changed proxy applies to the next one.
    fn net(&self) -> Client {
        Client::for_category(Egress::Indexers, &self.config.current())
    }
}

#[async_trait]
impl LoadedEngine for ProwlarrAdapter {
    async fn search(
        &self,
        req: EngineRequest<'_>,
        query: &str,
        opts: &SearchOptions,
    ) -> EngineRun<Vec<SearchResult>> {
        let mut tally = Tally::default();
        let answer = self
            .run_search(&req, &codec::query(query, opts), &mut tally)
            .await;
        let timed_out = matches!(answer, Err(IndexerError::Timeout(_)));
        let (result, promoted_link, flaresolverr_required) = match answer {
            Ok(answer) => {
                let name = &req.model.name;
                let results = answer
                    .releases
                    .into_iter()
                    .filter_map(|release| codec::search_result(release, req.parsed, name))
                    .collect();
                (
                    Ok(filter_results(results, opts, &req.parsed.id, name)),
                    answer.promoted_link,
                    // A mirror that failed on a challenge is no longer in use.
                    answer.challenged,
                )
            }
            Err(error) => (Err(error), None, tally.challenged),
        };
        EngineRun {
            engine: EngineKind::Prowlarr,
            result,
            promoted_link,
            flaresolverr_required,
            http_requests: Some(tally.requests),
            network_ms: Some(i64::try_from(tally.network.as_millis()).unwrap_or(i64::MAX)),
            retry_after_ms: tally.retry_after_ms,
            never_started: tally.calls == 0 && timed_out,
        }
    }

    async fn download(
        &self,
        req: EngineRequest<'_>,
        url: &str,
    ) -> Result<ResolvedDownload, GrabFailure> {
        self.run_download(&req, url).await
    }
}

enum Searched {
    Answered(Answer),
    /// The tracker asked for a captcha or 2FA code.
    LoginStopped,
}

struct Answer {
    releases: Vec<Release>,
    promoted_link: Option<String>,
    challenged: bool,
}

/// The host reports of a run's calls, added up.
#[derive(Default)]
struct Tally {
    calls: u32,
    requests: u32,
    network: Duration,
    challenged: bool,
    retry_after_ms: Option<i64>,
}

impl Tally {
    /// Returns the report with its wait capped: a tracker can ask for one that
    /// overflows the clock.
    fn add(&mut self, mut report: HostReport) -> HostReport {
        let cap = MAX_RETRY_AFTER_SECONDS * 1000;
        report.retry_after_ms = report.retry_after_ms.map(|wait| wait.min(cap));
        self.calls = self.calls.saturating_add(1);
        self.requests = self.requests.saturating_add(report.requests);
        self.network = self.network.saturating_add(report.network);
        self.challenged |= report.challenged;
        self.retry_after_ms = self.retry_after_ms.max(report.retry_after_ms);
        report
    }
}

/// Which of two links' failures a search reports.
fn reported(first: Option<IndexerError>, later: IndexerError) -> IndexerError {
    let Some(first) = first else {
        return later;
    };
    let longer = match (&first, &later) {
        (
            IndexerError::RateLimited { retry_after, .. },
            IndexerError::RateLimited {
                retry_after: other, ..
            },
        ) => other > retry_after,
        (_, IndexerError::RateLimited { .. }) => true,
        _ => false,
    };
    if longer { later } else { first }
}

fn check_login(req: &EngineRequest<'_>) -> Result<(), IndexerError> {
    let waiting = req.model.health_status.as_deref() == Some("needs_login");
    if waiting && req.parsed.login.is_some() {
        return Err(needs_login_error(&req.model.name));
    }
    Ok(())
}

/// The links to try, best first. The guest rewrites a legacy link to the first
/// current one, so trying those would only repeat that attempt.
fn mirrors(req: &EngineRequest<'_>) -> Vec<String> {
    let current = req.parsed.current_links();
    let active = req.model.active_link.as_deref();
    let active = active.filter(|link| current.iter().any(|own| own == link.trim_end_matches('/')));
    let mut links = search_candidates(req.parsed, active);
    links.retain(|link| current.contains(link));
    links
}

/// The address a login starts at on each link: the page with the form, or where
/// a `post` or `get` login goes. A `cookie` login sends nothing.
///
/// None for a `get` login on a page that is also a search path. A request for
/// it does not tell whether the guest logs in or searches, and an empty search
/// would look like a refused login.
fn login_urls(req: &EngineRequest<'_>) -> Vec<Url> {
    let login = req.parsed.login.as_ref();
    let Some(login) = login.filter(|l| matches!(l.method.as_str(), "form" | "post" | "get")) else {
        return Vec::new();
    };
    let Some(path) = &login.path else {
        return Vec::new();
    };
    let urls: Vec<_> = on_each_link(req, path).into_iter().flatten().collect();
    if login_by_get(req) {
        let mut searches = req.parsed.search.paths.iter();
        let shared = searches.any(|search| {
            let varies = [".Keywords", ".Query", ".Categories"]
                .iter()
                .any(|variable| search.path.contains(variable));
            varies
                || on_each_link(req, &search.path).iter().any(|search| {
                    let page = search.as_ref().map(page);
                    page.is_none() || urls.iter().any(|login| Some(self::page(login)) == page)
                })
        });
        if shared {
            return Vec::new();
        }
    }
    urls
}

fn login_by_get(req: &EngineRequest<'_>) -> bool {
    let login = req.parsed.login.as_ref();
    login.is_some_and(|login| login.method == "get")
}

/// `path` with the settings filled in, on each of the definition's links.
/// `None` where that gives no address.
fn on_each_link(req: &EngineRequest<'_>, path: &str) -> Vec<Option<Url>> {
    let config = parse_config(req.model);
    let links = req.parsed.current_links().into_iter();
    links
        .map(|link| {
            let context = build_context(
                req.parsed,
                "",
                &config,
                None,
                None,
                None,
                None,
                None,
                &[],
                Some(&link),
            );
            let path = try_render(path, &context).filter(|path| !path.is_empty())?;
            Url::parse(&scope::resolve(&link, &path)).ok()
        })
        .collect()
}

/// A URL without its query, which a login and a search can share a page by.
fn page(url: &Url) -> (&str, Option<&str>, Option<u16>, &str) {
    let port = url.port_or_known_default();
    (url.scheme(), url.host_str(), port, url.path())
}

/// Whether a search that came back empty stopped at a login that needs a
/// person: the guest swallows that into the same empty page. An outage, a rate
/// limit or a challenge can lead to the login page too, and says nothing about
/// the session. An accepted login needs nobody, however empty the search.
fn login_stopped(parsed: &ParsedDefinition, report: &HostReport) -> bool {
    parsed.login.as_ref().is_some_and(|l| l.needs_person())
        && matches!(report.login, LoginStage::Shown | LoginStage::Answered)
        && !report.challenged
}

/// Whether a search that came back empty without a failed request stopped at a
/// refused login. A refusal that no `error:` selector of the definition matches
/// is not among them: the guest takes it for an accepted login and searches
/// again, which is also what an honest empty search looks like.
fn login_refused(report: &HostReport) -> bool {
    report.login == LoginStage::Answered && !report.challenged
}

async fn stored_session(
    sessions: &SessionManager<'_>,
    model: &cardigann_definitions::Model,
) -> Result<Vec<String>, IndexerError> {
    Ok(sessions.stored_session(model.id).await?.unwrap_or_default())
}

/// Writes the session back when its cookies changed, and `stored` with it. The
/// answer is good either way, so a failure is only logged.
async fn save_session(
    sessions: &SessionManager<'_>,
    model: &cardigann_definitions::Model,
    stored: &mut Vec<String>,
    cookies: &Cookies,
) {
    if cookies.is_empty() || *cookies == codec::stored_cookies(stored) {
        return;
    }
    let cookies = codec::cookie_strings(cookies);
    match sessions.store_if_unchanged(model, stored, &cookies).await {
        Ok(true) => *stored = cookies,
        Ok(false) => tracing::debug!(
            indexer = %model.indexer_id,
            "Kept a Cardigann session stored during the call"
        ),
        Err(error) => tracing::warn!(
            indexer = %model.indexer_id,
            %error,
            "Cardigann could not save the login session"
        ),
    }
}

async fn park(
    sessions: &SessionManager<'_>,
    model: &cardigann_definitions::Model,
    rejected: &[String],
) -> IndexerError {
    if let Err(error) = sessions.invalidate_session(model.id, rejected).await {
        return error;
    }
    match sessions.park(model).await {
        Ok(_) => needs_login_error(&model.name),
        Err(error) => error,
    }
}

fn is_cloudflare(error: &CallError) -> bool {
    matches!(error, CallError::Guest(EngineError::Cloudflare(_)))
}

/// What broke, when it was the engine and not the tracker. Without the guest's
/// text, which quotes URLs.
fn engine_failure(error: &CallError) -> Option<String> {
    match error {
        CallError::Instantiate(_) | CallError::Trap(_) | CallError::MemoryLimit => {
            Some(error.to_string())
        }
        CallError::Guest(EngineError::Internal(_)) => {
            Some("the engine met an unhandled exception".to_owned())
        }
        CallError::Deadline | CallError::Guest(_) => None,
    }
}

fn log_engine_failure(req: &EngineRequest<'_>, error: &CallError) {
    if let Some(reason) = engine_failure(error) {
        tracing::warn!(
            indexer = %req.model.indexer_id,
            "The Prowlarr engine failed: {reason}"
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_retry_after_that_overflows_is_capped() {
        let mut tally = Tally::default();
        let report = tally.add(HostReport {
            retry_after_ms: Some(i64::MAX),
            ..HostReport::default()
        });
        assert_eq!(report.retry_after_ms, Some(86_400_000));
        assert_eq!(tally.retry_after_ms, Some(86_400_000));
    }
}

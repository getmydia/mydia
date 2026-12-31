//! A trusted certificate for the HTTPS listener from Let's Encrypt (or another
//! ACME certificate authority), for servers reached at their own domain
//! without a reverse proxy. Elixir has no counterpart.
//!
//! `ACME_DOMAIN` turns it on. The authority checks the domain with a
//! TLS-ALPN-01 challenge, which it opens on port 443 and the HTTPS listener
//! answers itself, so no other port is involved. The self-signed certificate
//! stays in use for every other name, and for this one until the first
//! certificate arrives: nothing here ever stops the server from starting.
//!
//! The server's own node on a tailnet (`crate::tailscale`) gets its
//! certificate here too, with a DNS-01 challenge instead ([`TxtPublisher`]).

mod issue;
mod store;

use std::path::Path;
use std::sync::{Arc, Mutex, PoisonError, RwLock};
use std::time::Duration;

use async_trait::async_trait;
use chrono::{DateTime, TimeDelta, Utc};
use instant_acme::{CertificateIdentifier, LetsEncrypt};
use mydia_config::Config;
use mydia_core::clock::Clock;
use mydia_net::Client;
use mydia_system::health::Observation;
use mydia_system::hooks::CertificateHealthSource;
use rand::Rng as _;
use rustls::pki_types::CertificateDer;
use rustls::sign::CertifiedKey;
use tokio::task::JoinHandle;
use url::{Host, Url};

use self::store::{Store, StoredCertificate};

/// The ALPN protocol of a TLS-ALPN-01 validation (RFC 8737).
pub const CHALLENGE_PROTOCOL: &[u8] = b"acme-tls/1";

/// How often a certificate that is not due yet is looked at again.
const CHECK_EVERY: Duration = Duration::from_hours(6);
/// Let's Encrypt refuses further orders after five failures in an hour.
const FIRST_RETRY: Duration = Duration::from_mins(15);
const LAST_RETRY: Duration = Duration::from_hours(12);
/// A renewal that fails has weeks to succeed: only a run of failures is worth
/// an alert.
const RENEWAL_FAILURES_BEFORE_ALERT: u32 = 3;

/// What the environment asks for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AcmeSettings {
    /// `ACME_DOMAIN`, lowercase.
    pub domain: String,
    /// `ACME_DIRECTORY_URL`, Let's Encrypt when unset.
    pub directory: String,
}

impl AcmeSettings {
    /// `None` when `ACME_DOMAIN` is unset or empty; an error says what is
    /// wrong with either variable.
    pub fn from_config(config: &Config) -> Result<Option<Self>, String> {
        let Some(domain) = env(config, "ACME_DOMAIN") else {
            return Ok(None);
        };
        let directory = directory_url(config)?;
        Ok(Some(Self {
            domain: domain_name(&domain).ok_or_else(|| {
                format!(
                    "ACME_DOMAIN must be one domain name, such as mydia.example.com, got: {domain:?}"
                )
            })?,
            directory,
        }))
    }
}

/// A non-empty environment variable, trimmed.
pub(crate) fn env(config: &Config, name: &str) -> Option<String> {
    config
        .env_with_prefix(name)
        .get(name)
        .map(|value| value.trim().to_owned())
        .filter(|value| !value.is_empty())
}

/// `ACME_DIRECTORY_URL`, Let's Encrypt when unset.
fn directory_url(config: &Config) -> Result<String, String> {
    match env(config, "ACME_DIRECTORY_URL") {
        None => Ok(LetsEncrypt::Production.url().to_owned()),
        Some(url) if Url::parse(&url).is_ok_and(|url| matches!(url.scheme(), "https" | "http")) => {
            Ok(url)
        }
        Some(_) => Err("ACME_DIRECTORY_URL must be an https:// URL".to_owned()),
    }
}

/// A public host name: no scheme, port, wildcard or IP address.
fn domain_name(raw: &str) -> Option<String> {
    let name = raw.strip_suffix('.').unwrap_or(raw);
    let valid = name.contains('.')
        && name.len() <= 253
        && name.split('.').all(|label| {
            (1..=63).contains(&label.len())
                && !label.starts_with('-')
                && !label.ends_with('-')
                && label
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b == b'-')
        });
    match Host::parse(name) {
        Ok(Host::Domain(domain)) if valid => Some(domain),
        _ => None,
    }
}

/// Puts a TXT record in the DNS zone of a domain somebody else hosts.
#[async_trait]
pub trait TxtPublisher: Send + Sync {
    /// Returns once the authority can see the record.
    async fn publish(&self, name: &str, value: &str) -> Result<(), String>;
}

/// How the authority checks that the domain is this server's.
#[derive(Clone)]
enum Validation {
    /// It connects to public port 443, which the HTTPS listener answers.
    TlsAlpn,
    /// It reads a TXT record, so it need not reach the server at all.
    Dns(Arc<dyn TxtPublisher>),
}

/// A certificate in use.
struct Current {
    stored: StoredCertificate,
    key: Arc<CertifiedKey>,
    not_before: DateTime<Utc>,
    not_after: DateTime<Utc>,
    /// How the authority names it in renewal questions.
    id: Option<CertificateIdentifier<'static>>,
}

impl Current {
    fn new(stored: StoredCertificate) -> Result<Self, String> {
        let key = stored.certified_key()?;
        let leaf: &CertificateDer<'_> = key.cert.first().ok_or("the chain is empty")?;
        let (_, parsed) =
            x509_parser::parse_x509_certificate(leaf.as_ref()).map_err(|e| e.to_string())?;
        let at = |time: x509_parser::time::ASN1Time| {
            DateTime::from_timestamp(time.timestamp(), 0).ok_or("the validity is out of range")
        };
        let not_before = at(parsed.validity().not_before)?;
        let not_after = at(parsed.validity().not_after)?;
        Ok(Self {
            not_before,
            not_after,
            id: CertificateIdentifier::try_from(leaf)
                .ok()
                .map(CertificateIdentifier::into_owned),
            stored,
            key: Arc::new(key),
        })
    }

    /// Two thirds into the lifetime, whatever that is: Let's Encrypt is
    /// shortening it from 90 days to 45.
    fn default_renewal(&self) -> DateTime<Utc> {
        self.not_before + (self.not_after - self.not_before) * 2 / 3
    }
}

/// Failures since the last success.
#[derive(Debug, Default)]
struct Failures {
    count: u32,
    last: Option<String>,
}

/// Gets, serves and renews the certificate. One per server (`Services`).
pub struct Acme {
    settings: Result<Option<AcmeSettings>, String>,
    validation: Validation,
    store: Store,
    client: Client,
    clock: Arc<dyn Clock>,
    current: RwLock<Option<Arc<Current>>>,
    /// Answers the authority while it checks the domain.
    challenge: RwLock<Option<Arc<CertifiedKey>>>,
    failures: Mutex<Failures>,
    /// Why the certificate in use is not stored yet.
    unsaved: Mutex<Option<String>>,
    task: Mutex<Option<JoinHandle<()>>>,
}

impl Acme {
    pub fn new(config: &Config, clock: Arc<dyn Clock>) -> Self {
        Self::build(
            config,
            clock,
            AcmeSettings::from_config(config),
            Validation::TlsAlpn,
            &config.data_root(),
        )
    }

    /// A certificate for `domain`, checked through a TXT record, with its
    /// account and files in `<dir>/acme`.
    pub fn with_dns(
        config: &Config,
        clock: Arc<dyn Clock>,
        domain: &str,
        publisher: Arc<dyn TxtPublisher>,
        dir: &Path,
    ) -> Self {
        let settings = directory_url(config).and_then(|directory| {
            let domain = domain_name(domain)
                .ok_or_else(|| format!("{domain:?} cannot have an HTTPS certificate"))?;
            Ok(Some(AcmeSettings { domain, directory }))
        });
        Self::build(config, clock, settings, Validation::Dns(publisher), dir)
    }

    fn build(
        config: &Config,
        clock: Arc<dyn Clock>,
        settings: Result<Option<AcmeSettings>, String>,
        validation: Validation,
        dir: &Path,
    ) -> Self {
        Self {
            settings,
            validation,
            store: Store::new(dir),
            client: Client::new(config),
            clock,
            current: RwLock::default(),
            challenge: RwLock::default(),
            failures: Mutex::default(),
            unsaved: Mutex::default(),
            task: Mutex::default(),
        }
    }

    /// The certificate for `server_name`, when it is this one's domain.
    pub fn certificate(&self, server_name: Option<&str>) -> Option<Arc<CertifiedKey>> {
        let current = self.current()?;
        server_name
            .is_some_and(|name| name.eq_ignore_ascii_case(&current.stored.domain))
            .then(|| current.key.clone())
    }

    /// The certificate while it is valid.
    pub fn valid_certificate(&self) -> Option<Arc<CertifiedKey>> {
        self.current()
            .filter(|current| current.not_after > self.clock.now())
            .map(|current| current.key.clone())
    }

    /// Why the last try failed, until one succeeds.
    pub fn last_failure(&self) -> Option<String> {
        if let Err(message) = &self.settings {
            return Some(message.clone());
        }
        self.failures
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .last
            .clone()
    }

    /// The answer to the validation in progress.
    pub fn challenge(&self) -> Option<Arc<CertifiedKey>> {
        self.challenge
            .read()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    /// Loads the stored certificate and keeps it valid from here on. Call it
    /// once the HTTPS listener accepts connections.
    pub fn start(self: &Arc<Self>) {
        let settings = match &self.settings {
            Ok(Some(settings)) => settings.clone(),
            Ok(None) => return,
            Err(message) => {
                tracing::error!("{message}; HTTPS keeps its self-signed certificate");
                return;
            }
        };
        self.load(&settings);
        let this = Arc::clone(self);
        let task = tokio::spawn(async move {
            loop {
                let wait = this.check(&settings).await;
                tokio::time::sleep(wait).await;
            }
        });
        *self.task.lock().unwrap_or_else(PoisonError::into_inner) = Some(task);
    }

    /// Stops renewing.
    pub fn stop(&self) {
        if let Some(task) = self
            .task
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take()
        {
            task.abort();
        }
    }

    fn current(&self) -> Option<Arc<Current>> {
        self.current
            .read()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    fn install(&self, current: Current) {
        *self.current.write().unwrap_or_else(PoisonError::into_inner) = Some(Arc::new(current));
    }

    fn load(&self, settings: &AcmeSettings) {
        let loaded = match self.store.certificate(settings) {
            Ok(None) => return,
            Ok(Some(stored)) => Current::new(stored),
            Err(message) => Err(message),
        };
        match loaded {
            Ok(current) => self.install(current),
            Err(error) => {
                tracing::warn!(%error, "cannot use the stored HTTPS certificate; requesting another");
            }
        }
    }

    /// Gets a certificate when there is none or it is due. Returns how long to
    /// wait before the next look.
    async fn check(&self, settings: &AcmeSettings) -> Duration {
        let current = self.current();
        if let Some(current) = &current
            && self.unsaved().is_some()
        {
            self.save(&current.stored);
        }
        // After a failure the renewal is due: another moment drawn from the
        // authority's window could be hours away.
        if let Some(current) = &current
            && self.failure_count() == 0
        {
            let due = self.renewal_time(settings, current).await;
            let left = (due - self.clock.now()).to_std().unwrap_or_default();
            if !left.is_zero() {
                return left.min(self.next_look());
            }
        }
        // A certificate can be replaced only once. If the last try got that
        // far, naming it again would fail for ever.
        let replaces = current
            .filter(|_| self.failure_count() == 0)
            .and_then(|current| current.id.clone());
        match self.obtain(settings, replaces).await {
            Ok(until) => {
                tracing::info!(domain = %settings.domain, %until, "HTTPS certificate issued");
                *self.failures.lock().unwrap_or_else(PoisonError::into_inner) = Failures::default();
                self.next_look()
            }
            Err(error) => {
                let wait = self.record_failure(&error);
                tracing::warn!(
                    domain = %settings.domain,
                    %error,
                    retry_in_minutes = wait.as_secs() / 60,
                    "could not get an HTTPS certificate"
                );
                wait
            }
        }
    }

    async fn obtain(
        &self,
        settings: &AcmeSettings,
        replaces: Option<CertificateIdentifier<'static>>,
    ) -> Result<DateTime<Utc>, String> {
        let stored = self.issue(settings, replaces).await?;
        // In use even when it cannot be saved: only a restart would miss it,
        // and `check` saves it later without another order.
        let current = Current::new(stored.clone())?;
        let until = current.not_after;
        self.install(current);
        self.save(&stored);
        Ok(until)
    }

    fn save(&self, stored: &StoredCertificate) {
        let error = self.store.save_certificate(stored).err();
        if let Some(error) = &error {
            tracing::error!(%error, "cannot save the HTTPS certificate; a restart would request another");
        }
        *self.unsaved.lock().unwrap_or_else(PoisonError::into_inner) = error;
    }

    fn unsaved(&self) -> Option<String> {
        self.unsaved
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    /// Sooner while the certificate is not stored.
    fn next_look(&self) -> Duration {
        if self.unsaved().is_some() {
            FIRST_RETRY
        } else {
            CHECK_EVERY
        }
    }

    /// When to renew: a random moment in the window the authority suggests
    /// (RFC 9773), or two thirds into the lifetime when it has no answer.
    async fn renewal_time(&self, settings: &AcmeSettings, current: &Current) -> DateTime<Utc> {
        let fallback = current.default_renewal();
        let Some(id) = &current.id else {
            return fallback;
        };
        match self.renewal_window(settings, id).await {
            Ok((start, end)) => moment_between(start, end).unwrap_or(fallback),
            Err(error) => {
                tracing::debug!(%error, "no renewal advice for the HTTPS certificate");
                fallback
            }
        }
    }

    fn failure_count(&self) -> u32 {
        self.failures
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .count
    }

    fn record_failure(&self, error: &str) -> Duration {
        let mut failures = self.failures.lock().unwrap_or_else(PoisonError::into_inner);
        failures.count = failures.count.saturating_add(1);
        failures.last = Some(error.to_owned());
        retry_delay(failures.count)
    }
}

/// `None` for an empty or reversed window, which RFC 9773 (section 4.2) counts
/// as no answer.
fn moment_between(start: DateTime<Utc>, end: DateTime<Utc>) -> Option<DateTime<Utc>> {
    let span = (end - start).num_seconds();
    (span > 0).then(|| start + TimeDelta::seconds(rand::rng().random_range(0..span)))
}

/// 15 minutes after the first failure, then twice as long each time, up to 12
/// hours.
fn retry_delay(failures: u32) -> Duration {
    let doublings = failures.saturating_sub(1).min(16);
    FIRST_RETRY.saturating_mul(1 << doublings).min(LAST_RETRY)
}

#[async_trait]
impl CertificateHealthSource for Acme {
    async fn observation(&self) -> Result<Option<Observation>, String> {
        let detail = if let Err(message) = &self.settings {
            Some(message.clone())
        } else {
            let valid = self
                .current()
                .is_some_and(|current| current.not_after > self.clock.now());
            let failures = self.failures.lock().unwrap_or_else(PoisonError::into_inner);
            failures
                .last
                .clone()
                .filter(|_| !valid || failures.count >= RENEWAL_FAILURES_BEFORE_ALERT)
                .or_else(|| {
                    self.unsaved().map(|error| {
                        format!("The HTTPS certificate works, but Mydia could not save it: {error}")
                    })
                })
        };
        Ok(detail.map(|detail| {
            Observation::new(
                "Mydia could not get its HTTPS certificate",
                Some(detail),
                "/admin/status",
            )
        }))
    }
}

#[cfg(test)]
mod tests {
    #![allow(
        clippy::unwrap_used,
        reason = "test: a setup failure must fail the test"
    )]

    use super::*;

    #[test]
    fn a_domain_is_one_public_host_name() {
        assert_eq!(
            domain_name("Mydia.Example.com.").as_deref(),
            Some("mydia.example.com")
        );
        for bad in [
            "https://mydia.example.com",
            "mydia.example.com:4443",
            "mydia.example.com/",
            "*.example.com",
            "a.example.com,b.example.com",
            "localhost",
            "192.0.2.1",
            "-a.example.com",
            "a..com",
        ] {
            assert_eq!(domain_name(bad), None, "{bad}");
        }
    }

    #[test]
    fn retries_slow_down_to_twice_a_day() {
        let minutes: Vec<u64> = [1, 2, 3, 6, 7, 100]
            .map(|n| retry_delay(n).as_secs() / 60)
            .to_vec();
        assert_eq!(minutes, [15, 30, 60, 480, 720, 720]);
    }

    #[test]
    fn renewal_defaults_to_two_thirds_of_any_lifetime() {
        let from = DateTime::from_timestamp(1_800_000_000, 0).unwrap();
        for days in [6, 45, 90] {
            let current = Current::new(certificate(from, days)).unwrap();
            assert_eq!(current.not_after, from + TimeDelta::days(days));
            assert_eq!(
                current.default_renewal(),
                from + TimeDelta::days(days) * 2 / 3
            );
        }
    }

    #[test]
    fn an_empty_or_reversed_renewal_window_is_no_answer() {
        let from = DateTime::from_timestamp(1_800_000_000, 0).unwrap();
        let hour = TimeDelta::hours(1);
        let moment = moment_between(from, from + hour).unwrap();
        assert!((from..from + hour).contains(&moment));
        assert_eq!(moment_between(from, from), None);
        assert_eq!(moment_between(from + hour, from), None);
    }

    /// An authority nothing answers for, and a certificate valid for years.
    async fn unreachable(root: &Path) -> (Acme, AcmeSettings) {
        let url = format!("http://{}/dir", mydia_core::test_support::refused_addr());
        let db = mydia_db::harness::TestDb::migrated(mydia_db::Backend::Sqlite).await;
        let config = mydia_config::load(
            &mydia_config::LoadOptions {
                env: std::collections::HashMap::from([
                    ("ACME_DOMAIN".to_owned(), "mydia.example.com".to_owned()),
                    ("ACME_DIRECTORY_URL".to_owned(), url),
                    ("MYDIA_DATA_DIR".to_owned(), root.display().to_string()),
                ]),
                ..mydia_config::LoadOptions::default()
            },
            db.db(),
        )
        .await
        .unwrap();
        let acme = Acme::new(&config, Arc::new(mydia_core::clock::SystemClock));
        let settings = acme.settings.clone().unwrap().unwrap();
        acme.install(Current::new(certificate(Utc::now(), 3650)).unwrap());
        (acme, settings)
    }

    #[tokio::test]
    async fn a_certificate_that_cannot_be_saved_is_reported_and_saved_later() {
        let root = tempfile::tempdir().unwrap();
        let (acme, settings) = unreachable(root.path()).await;
        // A file where the folder belongs.
        std::fs::write(root.path().join("acme"), "").unwrap();
        acme.save(&acme.current().unwrap().stored);
        assert_eq!(acme.check(&settings).await, FIRST_RETRY);
        let detail = acme.observation().await.unwrap().unwrap().detail.unwrap();
        assert!(detail.contains("could not save it"), "{detail}");

        std::fs::remove_file(root.path().join("acme")).unwrap();
        assert_eq!(acme.check(&settings).await, CHECK_EVERY);
        assert!(acme.observation().await.unwrap().is_none());
        assert!(root.path().join("acme/certificate.json").exists());
    }

    /// The certificate is far from due, so only the earlier failure makes
    /// `check` ask for another.
    #[tokio::test]
    async fn a_failed_renewal_is_tried_again_at_its_retry() {
        let root = tempfile::tempdir().unwrap();
        let (acme, settings) = unreachable(root.path()).await;
        assert_eq!(acme.check(&settings).await, CHECK_EVERY);
        acme.record_failure("refused");
        assert_eq!(acme.check(&settings).await, retry_delay(2));
        assert_eq!(acme.failure_count(), 2);
    }

    #[test]
    fn a_key_of_another_certificate_is_refused() {
        let from = DateTime::from_timestamp(1_800_000_000, 0).unwrap();
        let mut stored = certificate(from, 45);
        stored.private_key = certificate(from, 45).private_key;
        assert!(Current::new(stored).is_err());
    }

    fn certificate(from: DateTime<Utc>, days: i64) -> StoredCertificate {
        let at = |time: DateTime<Utc>| std::time::SystemTime::from(time).into();
        let key = rcgen::KeyPair::generate().unwrap();
        let mut params =
            rcgen::CertificateParams::new(vec!["mydia.example.com".to_owned()]).unwrap();
        params.not_before = at(from);
        params.not_after = at(from + TimeDelta::days(days));
        StoredCertificate {
            domain: "mydia.example.com".to_owned(),
            directory: "https://ca.test/dir".to_owned(),
            chain: params.self_signed(&key).unwrap().pem(),
            private_key: key.serialize_pem(),
        }
    }
}

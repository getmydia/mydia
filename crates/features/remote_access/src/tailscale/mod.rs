//! The server as a device of its own on the user's tailnet, so the web
//! interface opens from anywhere without a Tailscale install next to Mydia,
//! a published port or a reverse proxy. Experimental, off by default, no
//! Elixir counterpart.
//!
//! It is for people opening the interface in a browser. Players never use it:
//! paired devices keep their own p2p connection (`crate::p2p`), and nothing
//! here is offered to them as an address.
//!
//! [`Tailscale`] keeps one node running while `tailscale.enabled` is on. The
//! node serves the server's router on the tailnet's ports 80 and 443; the
//! trusted certificate for its `ts.net` name comes from [`Acme`] through a DNS
//! record that Tailscale sets ([`dns`]). Until there is one, and in a tailnet
//! where HTTPS is off, port 80 serves the interface itself: the tailnet
//! already encrypts it.
//!
//! The library (`tailscale-rs`) opens its own connections to Tailscale: the
//! proxy settings do not apply to it.

pub(crate) mod api;
mod dns;
mod serve;

use std::net::IpAddr;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use axum::Router;
use mydia_config::{Config, ConfigHandle};
use mydia_core::auth::Role;
use mydia_core::clock::Clock;
use mydia_events::{Audience, Event, EventBus};
use mydia_settings::ConfigReloaded;
use serde::Serialize;
use tailscale::config::BadFormatBehavior;
use tailscale::keys::NodeState;
use tailscale::{AuthState, Device};
use tokio::sync::broadcast::Receiver;
use tokio::sync::broadcast::error::RecvError;
use tokio::sync::watch;
use tokio::task::JoinHandle;
use url::Url;
use utoipa::ToSchema;

use self::dns::TailnetDns;
use self::serve::Site;
use crate::acme::{Acme, env};
use crate::settings;

/// The name the node asks for. Tailscale adds a number when it is taken, and
/// its console can rename the machine.
const HOSTNAME: &str = "mydia";
/// The tailnet's admin turned HTTPS certificates on.
const HTTPS_CAPABILITY: &str = "https";

/// How long the control server may take to answer.
const ANSWER_TIMEOUT: Duration = Duration::from_mins(1);
/// How often the node is asked about itself.
const POLL: Duration = Duration::from_secs(5);
/// Requests hang in the first moments after joining, before the other devices
/// know the node, so the address is not shown until then.
const SETTLE: Duration = Duration::from_secs(10);
const SHUTDOWN_TIMEOUT: Duration = Duration::from_secs(3);
const FIRST_RETRY: Duration = Duration::from_secs(5);
const LAST_RETRY: Duration = Duration::from_mins(5);

/// Where the connection stands.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, ToSchema)]
#[serde(rename_all = "snake_case")]
#[schema(as = TailscaleState)]
pub enum State {
    /// The setting is off.
    #[default]
    Off,
    Connecting,
    /// Somebody has to approve the device at `login_url`.
    NeedsLogin,
    Online,
    /// It failed and is tried again.
    Error,
}

/// Where the trusted certificate stands.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, ToSchema)]
#[serde(rename_all = "snake_case")]
#[schema(as = TailscaleHttps)]
pub enum Https {
    /// HTTPS certificates are off in the tailnet's settings.
    #[default]
    Disabled,
    /// The first certificate is being requested.
    Pending,
    Ready,
    /// The last request failed and is tried again.
    Failed,
}

/// The connection to the user's tailnet.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, ToSchema)]
#[schema(as = TailscaleStatus)]
pub struct Status {
    pub state: State,
    /// Tailscale's page to approve this device, while `needs_login`.
    pub login_url: Option<String>,
    /// The web interface's address on the tailnet, while `online`.
    pub url: Option<String>,
    /// The device's addresses on the tailnet, while `online`.
    #[schema(value_type = Vec<String>)]
    pub addresses: Vec<IpAddr>,
    pub https: Https,
    /// Why the connection or the certificate failed.
    pub error: Option<String>,
}

impl Status {
    fn of(state: State) -> Self {
        Self {
            state,
            ..Self::default()
        }
    }
}

/// The connection to the tailnet changed. Admins only, for the settings page.
#[derive(Debug, Clone, Copy, Serialize)]
pub struct TailscaleStatusChanged;

impl Event for TailscaleStatusChanged {
    const TOPIC: &'static str = "tailscale.status_changed";

    fn audience(&self) -> Audience {
        Audience::MinRole(Role::Admin)
    }
}

/// How one node's life ended.
enum End {
    /// The setting was turned off, or the server stops.
    Unwanted,
    Failed(String),
}

/// Runs the server's node on the user's tailnet. One per server (`Services`).
pub struct Tailscale {
    config: ConfigHandle,
    clock: Arc<dyn Clock>,
    events: EventBus,
    status: Mutex<Status>,
    stopping: watch::Sender<bool>,
    task: Mutex<Option<JoinHandle<()>>>,
}

impl Tailscale {
    pub fn new(config: ConfigHandle, clock: Arc<dyn Clock>, events: EventBus) -> Self {
        Self {
            config,
            clock,
            events,
            status: Mutex::default(),
            stopping: watch::Sender::new(false),
            task: Mutex::default(),
        }
    }

    pub fn status(&self) -> Status {
        self.status
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    /// Follows the setting from here on, serving `router` on the tailnet while
    /// it is on.
    pub fn start(self: &Arc<Self>, router: Router) {
        let wanted = Wanted {
            config: self.config.clone(),
            reloads: self.events.subscribe::<ConfigReloaded>(),
            stopping: self.stopping.subscribe(),
        };
        let this = Arc::clone(self);
        let task = tokio::spawn(async move { this.supervise(router, wanted).await });
        *self.task.lock().unwrap_or_else(PoisonError::into_inner) = Some(task);
    }

    /// Leaves the tailnet until the next start.
    pub async fn stop(&self) {
        self.stopping.send_replace(true);
        let task = self
            .task
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take();
        if let Some(mut task) = task
            && tokio::time::timeout(SHUTDOWN_TIMEOUT * 2, &mut task)
                .await
                .is_err()
        {
            task.abort();
        }
    }

    fn set(&self, status: Status) {
        let mut current = self.status.lock().unwrap_or_else(PoisonError::into_inner);
        if *current == status {
            return;
        }
        *current = status;
        drop(current);
        self.events.publish(TailscaleStatusChanged);
    }

    async fn supervise(&self, router: Router, mut wanted: Wanted) {
        // Outlives a node, so that a connection that drops again and again
        // does not order certificates again and again.
        let site = Arc::new(Site::default());
        let mut retry = FIRST_RETRY;
        loop {
            if !wanted.now() {
                site.close();
                self.set(Status::default());
                if !wanted.on().await {
                    return;
                }
                retry = FIRST_RETRY;
            }
            self.set(Status::of(State::Connecting));
            let End::Failed(error) = self.run_node(&router, &site, &mut wanted).await else {
                continue;
            };
            if self.status().state == State::Online {
                retry = FIRST_RETRY;
            }
            tracing::warn!(%error, retry_in_seconds = retry.as_secs(), "the Tailscale connection failed");
            self.set(Status {
                error: Some(error),
                ..Status::of(State::Error)
            });
            tokio::select! {
                () = tokio::time::sleep(retry) => {}
                () = wanted.off() => {}
            }
            retry = (retry * 2).min(LAST_RETRY);
        }
    }

    /// One node, from joining to its shutdown.
    async fn run_node(&self, router: &Router, site: &Arc<Site>, wanted: &mut Wanted) -> End {
        let config = self.config.current();
        let node = match NodeConfig::load(&config).await {
            Ok(node) => node,
            Err(error) => return End::Failed(error),
        };
        // The library's own TLS connections use the process default, which is
        // ambiguous without this: it also brings in aws-lc-rs.
        serve::install_crypto_provider();
        let device = tokio::select! {
            joined = tokio::time::timeout(ANSWER_TIMEOUT, Device::new(&node.config, None)) => {
                match joined {
                    Ok(Ok(device)) => device,
                    Ok(Err(error)) => return End::Failed(error.to_string()),
                    Err(_) => return End::Failed(NO_ANSWER.to_owned()),
                }
            }
            () = wanted.off() => return End::Unwanted,
        };
        let end = tokio::select! {
            error = self.serve(&device, &node, router, site) => End::Failed(error),
            () = wanted.off() => End::Unwanted,
        };
        device.force_shutdown(Some(SHUTDOWN_TIMEOUT)).await;
        end
    }

    /// Serves the router until something fails, and returns what did.
    async fn serve(
        &self,
        device: &Device,
        node: &NodeConfig,
        router: &Router,
        site: &Arc<Site>,
    ) -> String {
        if let Err(error) = self.authorized(device).await {
            return error;
        }
        self.set(Status::of(State::Connecting));
        let addresses = match addresses(device).await {
            Ok(addresses) => addresses,
            Err(error) => return error,
        };
        let mut listeners = match serve::listen(device, &addresses, router, site).await {
            Ok(listeners) => listeners,
            Err(error) => return error,
        };
        tokio::time::sleep(SETTLE).await;
        loop {
            match self.look(device, node, &addresses, site).await {
                Ok(status) => self.set(status),
                Err(error) => return error,
            }
            tokio::select! {
                () = tokio::time::sleep(POLL) => {}
                _ = listeners.join_next() => {
                    return "a listener on the tailnet stopped".to_owned();
                }
            }
        }
    }

    /// Waits until the device is part of a tailnet.
    async fn authorized(&self, device: &Device) -> Result<(), String> {
        loop {
            match answer(device.is_authorized()).await? {
                AuthState::Authorized => return Ok(()),
                AuthState::NotAuthorized(url) => {
                    // The page links to it, so nothing but a web page will do.
                    if !matches!(url.scheme(), "https" | "http") {
                        return Err(format!("the login address is not a web page: {url}"));
                    }
                    self.set(Status {
                        login_url: Some(url.into()),
                        ..Status::of(State::NeedsLogin)
                    });
                }
            }
            tokio::time::sleep(POLL).await;
        }
    }

    /// The state of a node that serves, starting or dropping its certificate
    /// as the tailnet's settings ask.
    async fn look(
        &self,
        device: &Device,
        node: &NodeConfig,
        served: &[IpAddr],
        site: &Site,
    ) -> Result<Status, String> {
        self.authorized(device).await?;
        if addresses(device).await? != served {
            return Err("the device's tailnet addresses changed".to_owned());
        }
        let info = answer(device.self_node()).await?;
        let name = info.fqdn_opt(false);
        match &name {
            Some(name) if info.node_capabilities.contains_key(HTTPS_CAPABILITY) => {
                site.open(name, || {
                    Arc::new(Acme::with_dns(
                        &self.config.current(),
                        self.clock.clone(),
                        name,
                        Arc::new(TailnetDns {
                            control: node.config.control_server_url.clone(),
                            keys: NodeState::from(&node.config.key_state),
                        }),
                        &node.dir,
                    ))
                });
            }
            _ => site.close(),
        }
        let (https, error) = site.https();
        Ok(Status {
            url: address(name.as_deref(), served, https),
            addresses: served.to_vec(),
            https,
            error,
            ..Status::of(State::Online)
        })
    }
}

const NO_ANSWER: &str = "Tailscale did not answer";

/// An answer from the node, which waits for the control server on some
/// questions for as long as it takes.
async fn answer<T>(
    question: impl Future<Output = Result<T, tailscale::Error>>,
) -> Result<T, String> {
    tokio::time::timeout(ANSWER_TIMEOUT, question)
        .await
        .map_err(|_| NO_ANSWER.to_owned())?
        .map_err(|error| error.to_string())
}

async fn addresses(device: &Device) -> Result<Vec<IpAddr>, String> {
    Ok(vec![
        answer(device.ipv4_addr()).await?.into(),
        answer(device.ipv6_addr()).await?.into(),
    ])
}

/// Where a browser on the tailnet opens the interface: by name when the
/// tailnet has names, over HTTPS once the certificate is there.
fn address(name: Option<&str>, addresses: &[IpAddr], https: Https) -> Option<String> {
    match name {
        Some(name) if https == Https::Ready => Some(format!("https://{name}")),
        Some(name) => Some(format!("http://{name}")),
        None => addresses.first().map(|ip| match ip {
            IpAddr::V4(ip) => format!("http://{ip}"),
            IpAddr::V6(ip) => format!("http://[{ip}]"),
        }),
    }
}

/// What a node starts from.
struct NodeConfig {
    config: tailscale::Config,
    /// `<data root>/tailscale`: the device's keys (which are its place in the
    /// tailnet) and its certificate.
    dir: PathBuf,
}

impl NodeConfig {
    async fn load(config: &Config) -> Result<Self, String> {
        let mut node = tailscale::Config::default();
        // Another control server than Tailscale's own, such as Headscale.
        if let Some(url) = env(config, "MYDIA_TAILSCALE_CONTROL_URL") {
            node.control_server_url = Url::parse(&url)
                .ok()
                .filter(|url| matches!(url.scheme(), "https" | "http"))
                .ok_or("MYDIA_TAILSCALE_CONTROL_URL must be an https:// URL")?;
        }
        node.requested_hostname = Some(HOSTNAME.to_owned());
        node.client_name = Some(HOSTNAME.to_owned());
        let dir = config.data_root().join("tailscale");
        let keys = dir.join("state.json");
        // Keys that cannot be read are lost either way: with new ones the
        // device joins again as another.
        node.key_state = tailscale::config::load_key_file(&keys, BadFormatBehavior::Overwrite)
            .await
            .map_err(|error| format!("cannot use {}: {error}", keys.display()))?;
        Ok(Self { config: node, dir })
    }
}

/// Whether the node should run: the setting is on and the server is not
/// stopping.
struct Wanted {
    config: ConfigHandle,
    reloads: Receiver<ConfigReloaded>,
    stopping: watch::Receiver<bool>,
}

impl Wanted {
    fn now(&self) -> bool {
        !*self.stopping.borrow() && settings::tailscale_enabled(&self.config.current())
    }

    /// Waits until the node should not run.
    async fn off(&mut self) {
        while self.now() && self.changed().await {}
    }

    /// Waits until the node should run; false when the server stops instead.
    async fn on(&mut self) -> bool {
        while !self.now() {
            if !self.changed().await {
                return false;
            }
        }
        true
    }

    /// Waits for a reload; false when the server stops.
    async fn changed(&mut self) -> bool {
        tokio::select! {
            reload = self.reloads.recv() => !matches!(reload, Err(RecvError::Closed)),
            _ = self.stopping.wait_for(|stopping| *stopping) => false,
        }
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
    fn the_address_is_the_best_one_there_is() {
        let ips: Vec<IpAddr> = vec!["100.64.0.7".parse().unwrap(), "fd7a::7".parse().unwrap()];
        let name = Some("mydia.tail1234.ts.net");
        let at = |name, https| address(name, &ips, https).unwrap();
        assert_eq!(at(name, Https::Ready), "https://mydia.tail1234.ts.net");
        for not_yet in [Https::Disabled, Https::Pending, Https::Failed] {
            assert_eq!(at(name, not_yet), "http://mydia.tail1234.ts.net");
        }
        assert_eq!(at(None, Https::Disabled), "http://100.64.0.7");
        assert_eq!(
            address(None, &ips[1..], Https::Disabled).unwrap(),
            "http://[fd7a::7]"
        );
    }
}

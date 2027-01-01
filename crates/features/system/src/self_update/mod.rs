//! Updating the server to a newer release.
//!
//! Only the binary from a release's server archive updates itself. An image or
//! a package is updated by whatever installed it ([`Unsupported::Managed`]).
//!
//! Two ways to replace the program ([`Method`]):
//!
//! - **Direct.** The server may write beside its own program (macOS, Windows, a
//!   Linux user service): it downloads the release, swaps the program and asks
//!   the binary to restart through [`RestartRequest`].
//! - **Helper.** The Linux system service runs as an unprivileged user that
//!   must not be able to change a program root runs. It only touches a request
//!   file; a root unit notices, runs `mydia update` and restarts the service.
//!   Nothing in the request is read, so the most the service can ask for is the
//!   update any admin could install.

pub mod install;
pub mod release;

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use mydia_config::{Config, ConfigHandle};
use mydia_core::error::{Classify, ErrorKind};
use mydia_http::services::Services;
use mydia_net::{Client, NetError};
use serde::Serialize;
use tokio::sync::watch;
use tokio::task::JoinHandle;
use utoipa::ToSchema;

use crate::hooks::{StreamingMetricsSource, StreamingSessionCounts};
use crate::settings::UPDATE_AUTO_INSTALL;
use crate::tools::ToolError;
use crate::update_check::{UpdateCheckSlot, available_update_against, parse_semver};
use release::{Asset, ReleaseSource, asset_for_current_platform};

/// The file whose change asks the root helper for an update.
pub const REQUEST_ENV: &str = "MYDIA_UPDATE_REQUEST";
/// The file the root helper writes its outcome to.
pub const RESULT_ENV: &str = "MYDIA_UPDATE_RESULT";
/// `false` in an image or a package, which something else updates.
const SELF_UPDATE_ENV: &str = "MYDIA_SELF_UPDATE";

/// How often unattended updates look for a moment nobody is watching. Nothing
/// goes online for this: the weekly update check knows the newest release.
const AUTO_INTERVAL: Duration = Duration::from_mins(15);
/// How long an unattended update that failed waits before the next try.
const AUTO_RETRY: Duration = Duration::from_hours(24);
/// How long the helper may take: its download alone may take 30 minutes.
const HELPER_TIMEOUT: Duration = Duration::from_mins(40);
const HELPER_POLL: Duration = Duration::from_secs(1);
/// How long the service manager may take to stop this server for the restart.
const RESTART_TIMEOUT: Duration = Duration::from_mins(5);

/// Why this server cannot update itself.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, ToSchema)]
#[serde(rename_all = "snake_case")]
#[schema(as = SystemUpdateUnsupported)]
pub enum Unsupported {
    /// Not built by a release.
    DevelopmentBuild,
    /// An image or a package: the next start would bring the old version back,
    /// or a package manager owns the file.
    Managed,
    /// Releases carry no server for this system and processor.
    Platform,
    /// The server may not write beside its own program.
    ReadOnly,
}

/// Why an update did not happen.
#[derive(Debug, thiserror::Error)]
pub enum UpdateError {
    #[error("{}", unsupported_text(*.0))]
    Unsupported(Unsupported),
    #[error("Mydia is already up to date")]
    UpToDate,
    #[error("another update is already running")]
    AlreadyRunning,
    #[error("download failed: {0}")]
    Download(#[from] NetError),
    #[error("the release has no checksum for {0}")]
    NoChecksum(&'static str),
    #[error("the downloaded release is not usable: {0}")]
    Archive(#[from] ToolError),
    #[error("the new version does not run on this machine: {0}")]
    DoesNotRun(String),
    #[error("could not replace the program: {0}")]
    Io(String),
    #[error("{0}")]
    Settings(String),
    #[error("someone started watching during the download")]
    Playing,
    #[error("the new version is installed, but Mydia did not restart: restart it yourself")]
    NotRestarted,
    /// What the root helper reported.
    #[error("{0}")]
    Helper(String),
}

fn unsupported_text(reason: Unsupported) -> &'static str {
    match reason {
        Unsupported::DevelopmentBuild => "this is not a release build, so it has no updates",
        Unsupported::Managed => {
            "this Mydia runs in a container or came from a package: update the image or the package"
        }
        Unsupported::Platform => "releases have no server download for this system",
        Unsupported::ReadOnly => {
            "Mydia may not replace its own program file: update it the way it was installed"
        }
    }
}

impl From<std::io::Error> for UpdateError {
    fn from(error: std::io::Error) -> Self {
        Self::Io(error.to_string())
    }
}

impl Classify for UpdateError {
    fn kind(&self) -> ErrorKind {
        match self {
            Self::Unsupported(_) | Self::UpToDate | Self::AlreadyRunning | Self::Playing => {
                ErrorKind::Conflict
            }
            Self::Download(_) => ErrorKind::Unavailable,
            Self::NoChecksum(_)
            | Self::Archive(_)
            | Self::DoesNotRun(_)
            | Self::Io(_)
            | Self::Settings(_)
            | Self::NotRestarted
            | Self::Helper(_) => ErrorKind::Internal,
        }
    }
}

/// What keeps a downloaded update from being installed. An update someone asked
/// for is never held.
#[derive(Clone)]
pub enum Hold {
    Never,
    WhilePlaying(Arc<dyn StreamingMetricsSource>),
    /// The root helper cannot see who is watching, so the server tells it with
    /// this file.
    WhileExists(PathBuf),
}

impl Hold {
    pub async fn is_held(&self) -> bool {
        match self {
            Self::Never => false,
            Self::WhilePlaying(streams) => is_playing(streams.as_ref()).await,
            Self::WhileExists(file) => file.exists(),
        }
    }
}

async fn is_playing(streams: &dyn StreamingMetricsSource) -> bool {
    streams.session_counts().await != StreamingSessionCounts::default()
}

/// The [`Hold::WhileExists`] file that goes with a request file.
pub fn hold_file(request: &Path) -> PathBuf {
    request.with_file_name("update-hold")
}

/// The program that is running and the version it was built as.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Installed {
    pub program: PathBuf,
    pub version: String,
    pub asset: Asset,
}

impl Installed {
    /// The running program, or why it cannot be updated. Call it before an
    /// update: Linux names a replaced program `mydia (deleted)`.
    pub fn current(config: &Config) -> Result<Self, Unsupported> {
        let version = crate::compat::release_version();
        if is_managed(config) {
            return Err(Unsupported::Managed);
        }
        if !is_release(version) {
            return Err(Unsupported::DevelopmentBuild);
        }
        let asset = asset_for_current_platform().ok_or(Unsupported::Platform)?;
        let program = running_program().ok_or(Unsupported::ReadOnly)?;
        Ok(Self {
            program,
            version: version.to_owned(),
            asset,
        })
    }

    /// Installs the newest release and returns its version. The running
    /// process keeps the old program until it restarts.
    pub async fn update(
        &self,
        net: &Client,
        source: &ReleaseSource,
        hold: &Hold,
    ) -> Result<String, UpdateError> {
        let version = self
            .newest(net, source)
            .await?
            .ok_or(UpdateError::UpToDate)?;
        if !install::can_replace(&self.program) {
            return Err(UpdateError::Unsupported(Unsupported::ReadOnly));
        }
        let version =
            install::install(net, source, self.asset, &version, &self.program, hold).await?;
        tracing::info!(from = %self.version, to = %version, "installed a new version of Mydia");
        Ok(version)
    }

    /// The release [`Self::update`] would install.
    pub async fn newest(
        &self,
        net: &Client,
        source: &ReleaseSource,
    ) -> Result<Option<String>, UpdateError> {
        source.newest(net, &self.version, &self.asset).await
    }
}

/// The path of the running program, symlinks resolved so that an update
/// replaces the program and not a link to it.
pub fn running_program() -> Option<PathBuf> {
    let program = std::env::current_exe().ok()?;
    // Windows would answer with a `\\?\` path, which not every tool accepts.
    if cfg!(windows) {
        return Some(program);
    }
    program.canonicalize().ok()
}

/// An image of a branch has `master-<sha>` as its version.
fn is_release(version: &str) -> bool {
    version != "0.0.0-dev" && parse_semver(version).is_some()
}

fn is_managed(config: &Config) -> bool {
    let switched_off = config
        .env_value(SELF_UPDATE_ENV)
        .is_some_and(|value| matches!(value.trim(), "false" | "0"));
    switched_off
        || config.env_value("KUBERNETES_SERVICE_HOST").is_some()
        || Path::new("/.dockerenv").exists()
        || Path::new("/run/.containerenv").exists()
}

/// Asks the binary to start again once the server has shut down.
#[derive(Debug)]
pub struct RestartRequest(watch::Sender<bool>);

impl Default for RestartRequest {
    fn default() -> Self {
        Self(watch::Sender::new(false))
    }
}

impl RestartRequest {
    pub fn request(&self) {
        self.0.send_replace(true);
    }

    pub fn is_requested(&self) -> bool {
        *self.0.borrow()
    }

    /// Completes once a restart is requested.
    pub async fn requested(&self) {
        // The sender lives as long as `self`, so waiting cannot fail.
        let _ = self.0.subscribe().wait_for(|requested| *requested).await;
    }
}

/// How this server replaces its program.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Method {
    Direct,
    Helper { request: PathBuf, result: PathBuf },
}

/// What an update is doing.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, ToSchema)]
#[serde(rename_all = "snake_case")]
#[schema(as = SystemUpdateState)]
pub enum UpdateState {
    #[default]
    Idle,
    /// Downloading and checking the release.
    Installing,
    /// The new program is in place and the server is about to restart.
    Restarting,
    Failed,
}

/// The server's own updates, for the status page.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, ToSchema)]
#[schema(as = SystemUpdateStatus)]
pub struct UpdateStatus {
    /// Null when the server can update itself.
    pub unsupported: Option<Unsupported>,
    pub state: UpdateState,
    /// Why the last update failed.
    pub error: Option<String>,
}

#[derive(Debug, Default)]
struct Progress {
    state: UpdateState,
    error: Option<String>,
}

/// Runs updates for the API and the unattended ones.
pub struct SelfUpdater {
    config: ConfigHandle,
    target: Result<(Installed, Method), Unsupported>,
    restart: Arc<RestartRequest>,
    progress: Mutex<Progress>,
    scheduler: Mutex<Option<JoinHandle<()>>>,
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

impl SelfUpdater {
    pub fn new(config: ConfigHandle, restart: Arc<RestartRequest>) -> Self {
        let current = config.current();
        let target = Installed::current(&current).and_then(|installed| {
            let method = method(&current, &installed.program)?;
            Ok((installed, method))
        });
        Self::with_target(config, restart, target)
    }

    /// An updater for an explicit program (tests).
    pub fn with_target(
        config: ConfigHandle,
        restart: Arc<RestartRequest>,
        target: Result<(Installed, Method), Unsupported>,
    ) -> Self {
        Self {
            config,
            target,
            restart,
            progress: Mutex::default(),
            scheduler: Mutex::default(),
        }
    }

    pub fn status(&self) -> UpdateStatus {
        let progress = lock(&self.progress);
        UpdateStatus {
            unsupported: self.target.as_ref().err().copied(),
            state: progress.state,
            error: progress.error.clone(),
        }
    }

    /// Starts an update in the background. One that is already running goes on.
    pub fn start(self: &Arc<Self>) -> Result<(), UpdateError> {
        self.begin(Hold::Never)
    }

    /// Like [`Self::start`], but gives up when someone is watching by the time
    /// the download is done.
    pub fn start_unattended(self: &Arc<Self>, services: &Services) -> Result<(), UpdateError> {
        self.begin(match services.get::<dyn StreamingMetricsSource>() {
            Some(streams) => Hold::WhilePlaying(streams),
            None => Hold::Never,
        })
    }

    fn begin(self: &Arc<Self>, hold: Hold) -> Result<(), UpdateError> {
        let (installed, method) = self.target.clone().map_err(UpdateError::Unsupported)?;
        {
            let mut progress = lock(&self.progress);
            if matches!(
                progress.state,
                UpdateState::Installing | UpdateState::Restarting
            ) {
                return Ok(());
            }
            *progress = Progress {
                state: UpdateState::Installing,
                error: None,
            };
        }
        let this = Arc::clone(self);
        tokio::spawn(async move {
            let outcome = match &method {
                Method::Direct => this.update_directly(&installed, &hold).await,
                Method::Helper { request, result } => ask_helper(request, result, &hold).await,
            };
            match (outcome, &method) {
                (Ok(()), Method::Direct) => {
                    this.set_progress(UpdateState::Restarting, None);
                    this.restart.request();
                }
                // The helper restarts the service, which ends this process.
                (Ok(()), Method::Helper { result, .. }) => {
                    this.set_progress(UpdateState::Restarting, None);
                    this.fail(&still_running(result).await);
                }
                (Err(error @ UpdateError::Playing), _) => {
                    tracing::info!(%error, "put the automatic update off");
                    this.set_progress(UpdateState::Idle, None);
                }
                (Err(error), _) => this.fail(&error),
            }
        });
        Ok(())
    }

    fn set_progress(&self, state: UpdateState, error: Option<String>) {
        *lock(&self.progress) = Progress { state, error };
    }

    fn fail(&self, error: &UpdateError) {
        tracing::warn!(%error, "could not update Mydia");
        self.set_progress(UpdateState::Failed, Some(error.to_string()));
    }

    async fn update_directly(&self, installed: &Installed, hold: &Hold) -> Result<(), UpdateError> {
        let config = self.config.current();
        let net = Client::new(&config);
        installed
            .update(&net, &ReleaseSource::from_config(&config), hold)
            .await?;
        Ok(())
    }

    /// Whether an unattended update should start now.
    pub async fn is_due(&self, services: &Services) -> bool {
        let Ok((installed, _)) = &self.target else {
            return false;
        };
        let config = self.config.current();
        let wanted = config
            .typed(&UPDATE_AUTO_INSTALL)
            .and_then(|value| value.as_bool())
            .unwrap_or(false);
        let available = services
            .get::<UpdateCheckSlot>()
            .and_then(|slot| available_update_against(&config, &slot, &installed.version));
        if !wanted || available.is_none() {
            return false;
        }
        match services.get::<dyn StreamingMetricsSource>() {
            Some(streams) => !is_playing(streams.as_ref()).await,
            None => true,
        }
    }

    /// Installs updates while the setting is on and nobody is watching.
    pub fn spawn_scheduler(self: &Arc<Self>, services: Services) {
        if self.target.is_err() {
            return;
        }
        let this = Arc::clone(self);
        let handle = tokio::spawn(async move {
            let mut last_try: Option<Instant> = None;
            loop {
                tokio::time::sleep(AUTO_INTERVAL).await;
                // One put off because someone was watching has not failed.
                let failed_lately = this.status().state == UpdateState::Failed
                    && last_try.is_some_and(|at| at.elapsed() < AUTO_RETRY);
                if failed_lately || !this.is_due(&services).await {
                    continue;
                }
                last_try = Some(Instant::now());
                if let Err(error) = this.start_unattended(&services) {
                    tracing::warn!(%error, "could not start the automatic update");
                }
            }
        });
        *lock(&self.scheduler) = Some(handle);
    }

    pub fn stop_scheduler(&self) {
        if let Some(handle) = lock(&self.scheduler).take() {
            handle.abort();
        }
    }
}

fn method(config: &Config, program: &Path) -> Result<Method, Unsupported> {
    if let (Some(request), Some(result)) =
        (config.env_value(REQUEST_ENV), config.env_value(RESULT_ENV))
    {
        return Ok(Method::Helper {
            request: request.into(),
            result: result.into(),
        });
    }
    if install::can_replace(program) {
        Ok(Method::Direct)
    } else {
        Err(Unsupported::ReadOnly)
    }
}

/// The helper's answer for [`UpdateError::Playing`].
const HELD: &str = "held";

/// Writes the helper's outcome for the server to read: a line that differs
/// each time, then `ok` or the error. Renamed into place, so never half read.
pub fn write_result(path: &Path, outcome: &Result<String, UpdateError>) -> std::io::Result<()> {
    let line = match outcome {
        Ok(_) => "ok".to_owned(),
        Err(UpdateError::Playing) => HELD.to_owned(),
        Err(error) => format!("error: {error}"),
    };
    let temp = path.with_extension("new");
    std::fs::write(&temp, format!("{}\n{line}\n", uuid::Uuid::new_v4()))?;
    std::fs::rename(&temp, path)
}

async fn ask_helper(request: &Path, result: &Path, hold: &Hold) -> Result<(), UpdateError> {
    let before = tokio::fs::read_to_string(result).await.ok();
    let hold_file = hold_file(request);
    show_hold(&hold_file, hold).await?;
    tokio::fs::write(request, b"").await?;
    let deadline = Instant::now() + HELPER_TIMEOUT;
    let answer = loop {
        tokio::time::sleep(HELPER_POLL).await;
        if let Some(answer) = new_answer(result, before.as_deref()).await {
            break answer;
        }
        if Instant::now() >= deadline {
            break Err(UpdateError::Helper(
                "the update service did not answer: see `journalctl -u mydia-update`".to_owned(),
            ));
        }
        show_hold(&hold_file, hold).await?;
    };
    show_hold(&hold_file, &Hold::Never).await?;
    answer
}

/// Creates or removes the file that tells the helper to wait.
async fn show_hold(file: &Path, hold: &Hold) -> std::io::Result<()> {
    if hold.is_held().await {
        return tokio::fs::write(file, b"").await;
    }
    match tokio::fs::remove_file(file).await {
        Err(error) if error.kind() != std::io::ErrorKind::NotFound => Err(error),
        _ => Ok(()),
    }
}

/// What the helper wrote since `before`.
async fn new_answer(result: &Path, before: Option<&str>) -> Option<Result<(), UpdateError>> {
    let now = tokio::fs::read_to_string(result).await.ok()?;
    if before == Some(now.as_str()) {
        return None;
    }
    let answer = now.lines().skip(1).collect::<Vec<_>>().join("\n");
    Some(match answer.strip_prefix("error: ") {
        Some(error) => Err(UpdateError::Helper(error.to_owned())),
        None if answer == HELD => Err(UpdateError::Playing),
        None => Ok(()),
    })
}

/// Waits for the restart the helper does after its `ok`, and returns why this
/// process is still here.
async fn still_running(result: &Path) -> UpdateError {
    let deadline = Instant::now() + RESTART_TIMEOUT;
    while Instant::now() < deadline {
        if let Some(Err(error)) = new_answer(result, None).await {
            return error;
        }
        tokio::time::sleep(HELPER_POLL).await;
    }
    UpdateError::NotRestarted
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_version_number_is_a_release() {
        for (version, release) in [
            ("1.0.0", true),
            ("1.0.0-beta.6", true),
            ("0.0.0-dev", false),
            ("master-abcdef0", false),
        ] {
            assert_eq!(is_release(version), release, "{version}");
        }
    }
}

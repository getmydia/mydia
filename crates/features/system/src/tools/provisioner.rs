//! The `ToolsProvisioner` service: downloads the pinned media-tool builds
//! for missing tools, verifies each SHA-256 before opening the archive,
//! extracts only the expected executables into `<data root>/tools/` and
//! reports their status. Failures never abort boot or an HTTP request.

use std::collections::HashMap;
use std::ffi::{OsStr, OsString};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use mydia_config::{Config, ConfigHandle, SettingDef};
use mydia_core::paths::to_stored;
use mydia_events::EventBus;
use mydia_events::tools::MediaToolsChanged;
use mydia_media::{ToolLookup, ToolName, configure_tools, find_tool_with};
use mydia_net::Client;
use serde::Serialize;
use utoipa::ToSchema;
use uuid::Uuid;

use super::archive::{ToolError, extract_tools, verify_sha256};
use super::manifest::{ArchiveKind, PinnedArtifact, artifacts_for_current_platform};
use crate::settings::{
    TOOLS_AUTO_PROVISION, TOOLS_FFMPEG_PATH, TOOLS_FFPROBE_PATH, TOOLS_FPCALC_PATH,
};

/// A large archive (the Windows build is about 115 MB) gets fifteen minutes.
const DOWNLOAD_TIMEOUT: Duration = Duration::from_mins(15);

/// Largest pinned archive accepted from the network.
const MAX_DOWNLOAD_BYTES: usize = 256 * 1024 * 1024;

/// Largest total uncompressed size extracted from one pinned archive.
const MAX_EXTRACTED_BYTES: u64 = 512 * 1024 * 1024;

fn download_temp_path(tools_dir: &Path, index: usize, extension: &str) -> PathBuf {
    tools_dir.join(format!(
        ".download-{index}-{}.{extension}",
        Uuid::new_v4().simple()
    ))
}

/// Whether `name` is exactly a name `download_temp_path` produces:
/// `.download-<artifact index>-<32 lowercase hex>.<zip|tar.gz>`.
fn is_download_temp_name(name: &str) -> bool {
    let Some(rest) = name.strip_prefix(".download-") else {
        return false;
    };
    let Some((index, rest)) = rest.split_once('-') else {
        return false;
    };
    let Some((uuid, extension)) = rest.split_once('.') else {
        return false;
    };
    !index.is_empty()
        && index.bytes().all(|byte| byte.is_ascii_digit())
        && uuid.len() == 32
        && uuid
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
        && [ArchiveKind::Zip, ArchiveKind::TarGz]
            .iter()
            .any(|kind| kind.extension() == extension)
}

/// Removes download archives a crashed run (SIGKILL, power loss) left in
/// `tools_dir`. Only regular files named exactly like `download_temp_path`
/// are touched, never directories, links or binaries. Runs under the
/// provisioner's single-flight guard, so no other run of this process is
/// downloading; failures are logged and never fail provisioning.
fn sweep_stale_downloads(tools_dir: &Path) {
    let entries = match std::fs::read_dir(tools_dir) {
        Ok(entries) => entries,
        Err(error) => {
            tracing::warn!(
                dir = %tools_dir.display(),
                %error,
                "Media tools: could not list the tools directory for stale downloads"
            );
            return;
        }
    };
    for entry in entries.flatten() {
        let Some(name) = entry.file_name().to_str().map(str::to_owned) else {
            continue;
        };
        if !is_download_temp_name(&name) {
            continue;
        }
        // `DirEntry::file_type` does not follow links.
        if !entry.file_type().is_ok_and(|kind| kind.is_file()) {
            continue;
        }
        let path = entry.path();
        match std::fs::remove_file(&path) {
            Ok(()) => {
                tracing::info!(path = %path.display(), "Media tools: removed a stale download");
            }
            Err(error) => {
                tracing::warn!(
                    path = %path.display(),
                    %error,
                    "Media tools: could not remove a stale download"
                );
            }
        }
    }
}

/// The tools the server resolves, in status order.
const TOOL_ORDER: [ToolName; 3] = [ToolName::Ffmpeg, ToolName::Ffprobe, ToolName::Fpcalc];

/// The provisioning status the admin endpoint returns.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, ToSchema)]
pub struct ToolsStatus {
    /// `tools.auto_provision`: whether boot downloads missing tools.
    pub auto_provision: bool,
    /// `<data root>/tools`, as a stored path.
    pub tools_dir: String,
    pub tools: Vec<ToolStatus>,
}

/// One media tool's state, source and location.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, ToSchema)]
pub struct ToolStatus {
    /// `ffmpeg`, `ffprobe` or `fpcalc`.
    pub name: String,
    /// The pinned build's version, when the platform has a manifest entry.
    pub version: Option<String>,
    /// `setting`, `provisioned` or `path` when ready.
    pub source: Option<String>,
    /// `ready`, `downloading`, `failed`, `missing` or `unsupported`.
    pub state: String,
    /// The resolved executable, as a stored path.
    pub path: Option<String>,
    /// Why provisioning failed.
    pub error: Option<String>,
}

/// Where a resolved tool came from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ToolSource {
    Setting,
    Provisioned,
    Path,
}

impl ToolSource {
    fn as_str(self) -> &'static str {
        match self {
            Self::Setting => "setting",
            Self::Provisioned => "provisioned",
            Self::Path => "path",
        }
    }
}

#[derive(Debug, Clone, Default)]
struct ToolRuntime {
    downloading: bool,
    failed: Option<String>,
}

/// The tool lookup for `config`: tool path settings (stored paths converted
/// with `to_native`) over `<data root>/tools`.
pub fn lookup_from_config(config: &Config) -> ToolLookup {
    ToolLookup {
        tools_dir: config.data_root().join("tools"),
        ffmpeg: configured_path(config, &TOOLS_FFMPEG_PATH),
        ffprobe: configured_path(config, &TOOLS_FFPROBE_PATH),
        fpcalc: configured_path(config, &TOOLS_FPCALC_PATH),
    }
}

fn configured_path(config: &Config, def: &SettingDef) -> Option<PathBuf> {
    config
        .typed(def)
        .and_then(|value| value.as_str().map(str::to_owned))
        .filter(|path| !path.is_empty())
        .map(|path| mydia_core::paths::to_native(&path))
}

/// Installs the process-wide tool lookup built from `config` (server boot
/// and config reloads).
pub fn apply_lookup(config: &Config) {
    configure_tools(Some(lookup_from_config(config)));
}

/// Starts the boot-time provisioning check when the server's
/// `ToolsProvisioner` service is registered. The server binary calls this
/// after `run`; tests calling `run` never trigger downloads.
pub fn boot_provision(services: &mydia_http::services::Services) {
    if let Some(provisioner) = services.get::<ToolsProvisioner>() {
        provisioner.start_boot();
    }
}

fn auto_provision(config: &Config) -> bool {
    config
        .typed(&TOOLS_AUTO_PROVISION)
        .and_then(|value| value.as_bool())
        .unwrap_or(true)
}

fn env_os(config: &Config, name: &str) -> Option<OsString> {
    if let Some(value) = config.env_value(name) {
        return Some(OsString::from(value));
    }
    #[cfg(windows)]
    {
        config
            .env_snapshot()
            .into_iter()
            .find(|(key, _)| key.eq_ignore_ascii_case(name))
            .map(|(_, value)| OsString::from(value))
    }
    #[cfg(not(windows))]
    {
        None
    }
}

fn resolve_tool(
    lookup: &ToolLookup,
    name: ToolName,
    path: Option<&OsStr>,
    pathext: Option<&OsStr>,
) -> Option<(ToolSource, PathBuf)> {
    let search_path = path.unwrap_or_else(|| OsStr::new(""));
    let found = find_tool_with(name.as_str(), Some(lookup), search_path, pathext)?;
    let source = if lookup.configured(name.as_str()) == Some(found.as_path()) {
        ToolSource::Setting
    } else if found.parent() == Some(lookup.tools_dir.as_path()) {
        ToolSource::Provisioned
    } else {
        ToolSource::Path
    };
    // With no `PATH` entry at all only the setting and provisioned copy count.
    if source == ToolSource::Path && path.is_none_or(OsStr::is_empty) {
        return None;
    }
    Some((source, found))
}

fn status_for(
    config: &Config,
    manifest: &[PinnedArtifact],
    runtime: &HashMap<ToolName, ToolRuntime>,
) -> ToolsStatus {
    let lookup = lookup_from_config(config);
    let path_env = env_os(config, "PATH").or_else(|| std::env::var_os("PATH"));
    let pathext = env_os(config, "PATHEXT").or_else(|| std::env::var_os("PATHEXT"));
    let tools = TOOL_ORDER
        .iter()
        .map(|&name| {
            let artifact = manifest
                .iter()
                .find(|artifact| artifact.tools.contains(&name));
            let version = artifact.map(|artifact| artifact.version.to_owned());
            let mut status = ToolStatus {
                name: name.as_str().to_owned(),
                version,
                source: None,
                state: "missing".to_owned(),
                path: None,
                error: None,
            };
            if let Some((source, path)) =
                resolve_tool(&lookup, name, path_env.as_deref(), pathext.as_deref())
            {
                status.source = Some(source.as_str().to_owned());
                "ready".clone_into(&mut status.state);
                status.path = Some(to_stored(&path));
                status.error = None;
                return status;
            }
            let state = runtime.get(&name).cloned().unwrap_or_default();
            if state.downloading {
                "downloading".clone_into(&mut status.state);
            } else if let Some(error) = state.failed {
                "failed".clone_into(&mut status.state);
                status.error = Some(error);
            } else if artifact.is_none() {
                "unsupported".clone_into(&mut status.state);
            }
            status
        })
        .collect();
    ToolsStatus {
        auto_provision: auto_provision(config),
        tools_dir: to_stored(&lookup.tools_dir),
        tools,
    }
}

/// The status without a registered provisioner (only in partial test apps):
/// current lookup, the platform manifest and no run state.
pub(crate) fn status_without_provisioner(config: &Config) -> ToolsStatus {
    status_for(config, artifacts_for_current_platform(), &HashMap::new())
}

/// Provisions the pinned media tools. Registered in `Services` by the
/// `system` feature.
pub struct ToolsProvisioner {
    config: ConfigHandle,
    events: EventBus,
    data_dir: PathBuf,
    manifest: Arc<[PinnedArtifact]>,
    states: Mutex<HashMap<ToolName, ToolRuntime>>,
    running: AtomicBool,
}

impl ToolsProvisioner {
    /// The provisioner for `config` with the current platform's pinned
    /// manifest.
    pub fn new(config: ConfigHandle, events: EventBus) -> Self {
        let manifest: Arc<[PinnedArtifact]> = Arc::from(artifacts_for_current_platform());
        Self::with_manifest(config, manifest, events)
    }

    /// A provisioner with an explicit manifest (tests use local archives).
    pub fn with_manifest(
        config: ConfigHandle,
        manifest: Arc<[PinnedArtifact]>,
        events: EventBus,
    ) -> Self {
        let data_dir = config.current().data_root();
        Self {
            config,
            events,
            data_dir,
            manifest,
            states: Mutex::new(HashMap::new()),
            running: AtomicBool::new(false),
        }
    }

    /// The current status of every media tool.
    pub fn status(&self) -> ToolsStatus {
        let config = self.config.current();
        let runtime = self.snapshot();
        status_for(&config, self.manifest.as_ref(), &runtime)
    }

    /// Starts a provisioning run when auto-provision is on and a missing
    /// tool has a pinned artifact. Does nothing while a run is in flight.
    pub fn start_boot(self: &Arc<Self>) {
        let config = self.config.current();
        if !auto_provision(&config) {
            return;
        }
        self.spawn_run(false);
    }

    /// Starts a provisioning run for missing or failed tools even when
    /// auto-provision is off, and returns the current status.
    pub fn retry(self: &Arc<Self>) -> ToolsStatus {
        self.spawn_run(true);
        self.status()
    }

    /// Applies the reloaded configuration's tool lookup, announces the
    /// change and starts a run if auto-provision is on and tools are still
    /// missing.
    pub fn on_config_reload(self: &Arc<Self>, config: &Config) {
        apply_lookup(config);
        self.events.publish(MediaToolsChanged);
        self.start_boot();
    }

    fn snapshot(&self) -> HashMap<ToolName, ToolRuntime> {
        self.states
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    fn plan(&self, include_failed: bool) -> Vec<(usize, Vec<ToolName>)> {
        let config = self.config.current();
        let lookup = lookup_from_config(&config);
        let runtime = self.snapshot();
        let path_env = env_os(&config, "PATH").or_else(|| std::env::var_os("PATH"));
        let pathext = env_os(&config, "PATHEXT").or_else(|| std::env::var_os("PATHEXT"));
        let mut plan = Vec::new();
        for (index, artifact) in self.manifest.iter().enumerate() {
            let mut wanted = Vec::new();
            for &tool in artifact.tools {
                if resolve_tool(&lookup, tool, path_env.as_deref(), pathext.as_deref()).is_some() {
                    continue;
                }
                let state = runtime.get(&tool).cloned().unwrap_or_default();
                if include_failed || (!state.downloading && state.failed.is_none()) {
                    wanted.push(tool);
                }
            }
            if !wanted.is_empty() {
                plan.push((index, wanted));
            }
        }
        plan
    }

    /// Starts one background run of `plan`; false when a run is already in
    /// flight or nothing needs provisioning.
    fn spawn_run(self: &Arc<Self>, include_failed: bool) -> bool {
        if self
            .running
            .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
            .is_err()
        {
            return false;
        }
        let plan = self.plan(include_failed);
        if plan.is_empty() {
            self.running.store(false, Ordering::Release);
            return false;
        }
        let Ok(handle) = tokio::runtime::Handle::try_current() else {
            tracing::warn!("Media tools: no async runtime; not provisioning");
            self.running.store(false, Ordering::Release);
            return false;
        };
        {
            let mut states = self.states.lock().unwrap_or_else(PoisonError::into_inner);
            for (_, tools) in &plan {
                for tool in tools {
                    let state = states.entry(*tool).or_default();
                    state.downloading = true;
                    state.failed = None;
                }
            }
        }
        let this = Arc::clone(self);
        handle.spawn(async move {
            this.run(plan).await;
            this.running.store(false, Ordering::Release);
        });
        true
    }

    async fn run(&self, plan: Vec<(usize, Vec<ToolName>)>) {
        let config = self.config.current();
        let client = Client::new(&config);
        let tools_dir = self.data_dir.join("tools");
        if let Err(error) = tokio::fs::create_dir_all(&tools_dir).await {
            let reason = format!("could not create the tools directory: {error}");
            for (_, tools) in &plan {
                for tool in tools {
                    self.mark_failed(*tool, format!("{}: {reason}", tool.as_str()));
                }
            }
            return;
        }
        let sweep_dir = tools_dir.clone();
        if let Err(error) =
            tokio::task::spawn_blocking(move || sweep_stale_downloads(&sweep_dir)).await
        {
            tracing::warn!(%error, "Media tools: stale download sweep failed");
        }
        let mut provisioned = false;
        for (index, tools) in plan {
            let Some(artifact) = self.manifest.get(index).copied() else {
                continue;
            };
            match self
                .provision_artifact(&client, index, &artifact, &tools, &tools_dir)
                .await
            {
                Ok(()) => {
                    tracing::info!(
                        tools = ?tools.iter().map(ToolName::as_str).collect::<Vec<_>>(),
                        "Media tools: provisioned"
                    );
                    for tool in &tools {
                        self.mark_done(*tool);
                    }
                    provisioned = true;
                }
                Err(reason) => {
                    tracing::warn!(
                        tools = ?tools.iter().map(ToolName::as_str).collect::<Vec<_>>(),
                        %reason,
                        "Media tools: provisioning failed"
                    );
                    for tool in &tools {
                        self.mark_failed(*tool, format!("{}: {reason}", tool.as_str()));
                    }
                }
            }
        }
        if provisioned {
            self.events.publish(MediaToolsChanged);
        }
    }

    async fn provision_artifact(
        &self,
        client: &Client,
        index: usize,
        artifact: &PinnedArtifact,
        tools: &[ToolName],
        tools_dir: &Path,
    ) -> Result<(), String> {
        let temp = download_temp_path(tools_dir, index, artifact.kind.extension());
        if let Err(error) = client
            .download_to_file(artifact.url, &temp, DOWNLOAD_TIMEOUT, MAX_DOWNLOAD_BYTES)
            .await
        {
            let _ = tokio::fs::remove_file(&temp).await;
            return Err(format!("download failed: {error}"));
        }
        let temp_for_verify = temp.clone();
        let dir_for_extract = tools_dir.to_path_buf();
        let wanted = tools.to_vec();
        let expected_sha = artifact.sha256;
        let kind = artifact.kind;
        let result = tokio::task::spawn_blocking(move || -> Result<Vec<ToolName>, ToolError> {
            verify_sha256(&temp_for_verify, expected_sha)?;
            extract_tools(
                &temp_for_verify,
                kind,
                &wanted,
                &dir_for_extract,
                MAX_EXTRACTED_BYTES,
            )
        })
        .await;
        let _ = tokio::fs::remove_file(&temp).await;
        match result {
            Ok(Ok(_found)) => Ok(()),
            Ok(Err(error)) => Err(error.to_string()),
            Err(error) => Err(format!("archive processing failed: {error}")),
        }
    }

    fn mark_done(&self, tool: ToolName) {
        let mut states = self.states.lock().unwrap_or_else(PoisonError::into_inner);
        let state = states.entry(tool).or_default();
        state.downloading = false;
        state.failed = None;
    }

    fn mark_failed(&self, tool: ToolName, error: String) {
        let mut states = self.states.lock().unwrap_or_else(PoisonError::into_inner);
        let state = states.entry(tool).or_default();
        state.downloading = false;
        state.failed = Some(error);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn download_temp_names_match_only_the_provisioner_pattern() {
        let dir = Path::new("tools");
        for extension in ["zip", "tar.gz"] {
            let path = download_temp_path(dir, 3, extension);
            let name = path.file_name().unwrap().to_str().unwrap();
            assert!(is_download_temp_name(name), "{name}");
        }
        let uuid = "0123456789abcdef0123456789abcdef";
        for name in [
            "ffmpeg",
            "ffmpeg.exe",
            ".download-",
            ".download-0.zip",
            &format!(".download--{uuid}.zip"),
            &format!(".download-x-{uuid}.zip"),
            &format!(".download-0-{uuid}.tar"),
            &format!(".download-0-{uuid}.zip.part"),
            &format!(".download-0-{}.zip", uuid.to_uppercase()),
            &format!(".download-0-{}.zip", &uuid[1..]),
            &format!(".tmp-ffmpeg-1-{uuid}"),
            &format!("download-0-{uuid}.zip"),
        ] {
            assert!(!is_download_temp_name(name), "{name}");
        }
    }
}

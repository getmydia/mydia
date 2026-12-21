//! Locating ffmpeg/ffprobe and owning the processes spawned from them.

use std::collections::VecDeque;
use std::ffi::{OsStr, OsString};
use std::io::PipeReader;
use std::path::{Path, PathBuf};
use std::process::{ExitStatus, Stdio};
use std::sync::{Arc, Mutex, OnceLock, PoisonError, RwLock};
use std::time::Duration;

use tokio::fs::File as AsyncFile;
use tokio::io::{AsyncBufReadExt, AsyncReadExt, BufReader};
use tokio::process::{Child, ChildStdout, Command};

use crate::MediaError;

/// Lines of stderr kept per child.
const STDERR_KEEP: usize = 5;

/// The exit code of a finished process in Elixir's `System.cmd/3` shape: the
/// exit status, or `128 + signal` on Unix when a signal terminated it (what an
/// Erlang `:exit_status` port reports).
#[must_use]
pub fn exit_code(status: &ExitStatus) -> i32 {
    if let Some(code) = status.code() {
        return code;
    }
    #[cfg(unix)]
    {
        use std::os::unix::process::ExitStatusExt as _;
        status.signal().map_or(-1, |signal| 128 + signal)
    }
    #[cfg(not(unix))]
    {
        -1
    }
}

/// The media tools the server resolves and provisions.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ToolName {
    Ffmpeg,
    Ffprobe,
    Fpcalc,
}

impl ToolName {
    /// The name settings and [`find_tool`] use (`ffmpeg`, `ffprobe`, `fpcalc`).
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Ffmpeg => "ffmpeg",
            Self::Ffprobe => "ffprobe",
            Self::Fpcalc => "fpcalc",
        }
    }

    /// The executable's file name (`ffmpeg`, `ffmpeg.exe` on Windows).
    #[cfg(windows)]
    pub fn binary_name(&self) -> &'static str {
        match self {
            Self::Ffmpeg => "ffmpeg.exe",
            Self::Ffprobe => "ffprobe.exe",
            Self::Fpcalc => "fpcalc.exe",
        }
    }

    /// The executable's file name (`ffmpeg`, `ffmpeg.exe` on Windows).
    #[cfg(not(windows))]
    pub fn binary_name(&self) -> &'static str {
        self.as_str()
    }

    /// Parses [`Self::as_str`]'s names; anything else is no media tool.
    pub fn from_name(name: &str) -> Option<Self> {
        match name {
            "ffmpeg" => Some(Self::Ffmpeg),
            "ffprobe" => Some(Self::Ffprobe),
            "fpcalc" => Some(Self::Fpcalc),
            _ => None,
        }
    }
}

/// Where media tools may be found: an explicit setting per tool, then a
/// provisioned directory (`<data root>/tools`), then `PATH`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ToolLookup {
    pub tools_dir: PathBuf,
    pub ffmpeg: Option<PathBuf>,
    pub ffprobe: Option<PathBuf>,
    pub fpcalc: Option<PathBuf>,
}

impl ToolLookup {
    /// The configured path for `name`, if any.
    pub fn configured(&self, name: &str) -> Option<&Path> {
        match ToolName::from_name(name)? {
            ToolName::Ffmpeg => self.ffmpeg.as_deref(),
            ToolName::Ffprobe => self.ffprobe.as_deref(),
            ToolName::Fpcalc => self.fpcalc.as_deref(),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Tool {
    Ffmpeg,
    Ffprobe,
}

impl Tool {
    fn name(self) -> &'static str {
        match self {
            Self::Ffmpeg => "ffmpeg",
            Self::Ffprobe => "ffprobe",
        }
    }
}

#[derive(Debug, Clone)]
pub struct Tools {
    ffmpeg: PathBuf,
    ffprobe: PathBuf,
}

impl Tools {
    /// Tools at known paths (tests point these at stand-in scripts).
    pub fn new(ffmpeg: PathBuf, ffprobe: PathBuf) -> Self {
        Self { ffmpeg, ffprobe }
    }

    /// Finds `ffmpeg` and `ffprobe` through [`find_tool`] (configured
    /// setting, provisioned tools directory, then `PATH`).
    pub fn from_env() -> Result<Self, MediaError> {
        Ok(Self {
            ffmpeg: find_on_path(Tool::Ffmpeg.name())?,
            ffprobe: find_on_path(Tool::Ffprobe.name())?,
        })
    }

    pub fn path(&self, tool: Tool) -> &Path {
        match tool {
            Tool::Ffmpeg => &self.ffmpeg,
            Tool::Ffprobe => &self.ffprobe,
        }
    }

    /// Starts `tool` with stdin closed, stdout piped and stderr drained into a
    /// five-line tail. The child is killed when the handle drops.
    pub fn spawn(&self, tool: Tool, args: &[OsString]) -> Result<ManagedChild, MediaError> {
        let mut child = Command::new(self.path(tool))
            .args(args)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true)
            .spawn()?;

        let tail = Arc::new(Mutex::new(VecDeque::with_capacity(STDERR_KEEP)));
        // The pipe must be drained whatever happens: a full pipe blocks the
        // process forever, which looks like a stall rather than a failure.
        let drain = child.stderr.take().map(|stderr| {
            let tail = Arc::clone(&tail);
            tokio::spawn(async move {
                let mut lines = BufReader::new(stderr).lines();
                while let Ok(Some(line)) = lines.next_line().await {
                    if let Ok(mut tail) = tail.lock() {
                        if tail.len() == STDERR_KEEP {
                            tail.pop_front();
                        }
                        tail.push_back(line);
                    }
                }
            })
        });

        Ok(ManagedChild {
            child,
            tail,
            drain,
            merged: None,
        })
    }

    /// Starts `tool` with stderr merged into stdout at the pipe level
    /// (`stderr_to_stdout: true`): both streams share one write end, so the
    /// output keeps the order the process wrote it in. The child is killed
    /// when the handle drops.
    fn spawn_merged(&self, tool: Tool, args: &[OsString]) -> Result<ManagedChild, MediaError> {
        let (reader, writer) = std::io::pipe()?;
        let stderr = writer.try_clone()?;
        let child = Command::new(self.path(tool))
            .args(args)
            .stdin(Stdio::null())
            .stdout(Stdio::from(writer))
            .stderr(Stdio::from(stderr))
            .kill_on_drop(true)
            .spawn()?;
        Ok(ManagedChild {
            child,
            tail: Arc::new(Mutex::new(VecDeque::with_capacity(STDERR_KEEP))),
            drain: None,
            merged: Some(AsyncFile::from_std(pipe_reader_file(reader))),
        })
    }

    /// Runs `tool` to completion and returns stdout with stderr merged in at
    /// the pipe level (`stderr_to_stdout: true`), in the order written. A
    /// non-zero exit is [`MediaError::Failed`] with the last five combined
    /// lines as its tail, and exceeding `timeout` kills the process.
    pub async fn run_merged(
        &self,
        tool: Tool,
        args: &[OsString],
        timeout: Duration,
    ) -> Result<Vec<u8>, MediaError> {
        let mut child = self.spawn_merged(tool, args)?;
        let mut merged = child
            .merged
            .take()
            .ok_or_else(|| MediaError::Io(std::io::Error::other("child has no merged pipe")))?;
        let mut out = Vec::new();
        tokio::time::timeout(timeout, merged.read_to_end(&mut out))
            .await
            .map_err(|_| MediaError::Timeout)??;
        let status = child.wait_with_timeout(timeout).await?;
        if status.success() {
            Ok(out)
        } else {
            Err(MediaError::Failed {
                exit_code: exit_code(&status),
                stderr_tail: tail_lines(&out),
            })
        }
    }

    /// Runs `tool` to completion and returns its stdout. A non-zero exit is
    /// [`MediaError::Failed`], and exceeding `timeout` kills the process.
    pub async fn run(
        &self,
        tool: Tool,
        args: &[OsString],
        timeout: Duration,
    ) -> Result<Vec<u8>, MediaError> {
        let mut child = self.spawn(tool, args)?;
        let mut stdout = child
            .stdout()
            .ok_or_else(|| MediaError::Io(std::io::Error::other("child has no stdout pipe")))?;
        let mut out = Vec::new();
        tokio::time::timeout(timeout, stdout.read_to_end(&mut out))
            .await
            .map_err(|_| MediaError::Timeout)??;
        let status = child.wait_with_timeout(timeout).await?;
        if status.success() {
            Ok(out)
        } else {
            Err(MediaError::Failed {
                exit_code: exit_code(&status),
                stderr_tail: child.stderr_tail(),
            })
        }
    }
}

/// The process-wide tool lookup (server boot and config reloads).
static TOOL_LOOKUP: OnceLock<RwLock<Option<ToolLookup>>> = OnceLock::new();

#[cfg(unix)]
fn pipe_reader_file(reader: PipeReader) -> std::fs::File {
    std::fs::File::from(std::os::fd::OwnedFd::from(reader))
}

#[cfg(windows)]
fn pipe_reader_file(reader: PipeReader) -> std::fs::File {
    std::fs::File::from(std::os::windows::io::OwnedHandle::from(reader))
}

/// The last (up to five) lines of a process's combined output.
fn tail_lines(output: &[u8]) -> Vec<String> {
    let text = String::from_utf8_lossy(output);
    let mut lines: Vec<String> = text.lines().map(str::to_owned).collect();
    let keep_from = lines.len().saturating_sub(STDERR_KEEP);
    lines.drain(..keep_from);
    lines
}

fn tool_lookup_cell() -> &'static RwLock<Option<ToolLookup>> {
    TOOL_LOOKUP.get_or_init(|| RwLock::new(None))
}

/// Sets the process-wide tool lookup; `None` restores the `PATH`-only
/// lookup. A poisoned lock is recovered rather than propagated.
pub fn configure_tools(lookup: Option<ToolLookup>) {
    *tool_lookup_cell()
        .write()
        .unwrap_or_else(PoisonError::into_inner) = lookup;
}

/// A snapshot of the process-wide tool lookup.
pub fn current_tool_lookup() -> Option<ToolLookup> {
    tool_lookup_cell()
        .read()
        .unwrap_or_else(PoisonError::into_inner)
        .clone()
}

fn find_on_path(name: &'static str) -> Result<PathBuf, MediaError> {
    find_tool(name).ok_or(MediaError::ToolMissing(name))
}

/// Resolves `name` through the process-wide [`ToolLookup`], then `PATH`.
///
/// Order: the configured path for the tool if it is executable,
/// `<tools_dir>/<binary name>` (with `PATHEXT` candidates on Windows) if it
/// is executable, then the first executable entry on `PATH`. A missing or
/// non-executable setting falls through. With no configured lookup this is
/// the `PATH` lookup alone.
pub fn find_tool(name: &str) -> Option<PathBuf> {
    let lookup = current_tool_lookup();
    let pathext = std::env::var_os("PATHEXT");
    match std::env::var_os("PATH") {
        Some(path) => find_tool_with(name, lookup.as_ref(), &path, pathext.as_deref()),
        // Without PATH only a configured or provisioned tool can match.
        None => find_tool_opt(name, lookup.as_ref(), None, pathext.as_deref()),
    }
}

/// [`find_tool`]'s pure core, for tests: the same precedence against
/// `lookup`, `path` and `pathext`.
pub fn find_tool_with(
    name: &str,
    lookup: Option<&ToolLookup>,
    path: &OsStr,
    pathext: Option<&OsStr>,
) -> Option<PathBuf> {
    find_tool_opt(name, lookup, Some(path), pathext)
}

fn find_tool_opt(
    name: &str,
    lookup: Option<&ToolLookup>,
    path: Option<&OsStr>,
    pathext: Option<&OsStr>,
) -> Option<PathBuf> {
    if let Some(lookup) = lookup {
        if let Some(configured) = lookup.configured(name)
            && is_executable(configured)
        {
            return Some(configured.to_path_buf());
        }
        let names = candidate_names(name, pathext);
        if let Some(found) = names
            .iter()
            .map(|candidate| lookup.tools_dir.join(candidate))
            .find(|candidate| is_executable(candidate))
        {
            return Some(found);
        }
    }
    find_tool_in(name, path?, pathext)
}

/// The first `name` executable on `PATH`. On Windows each entry is tried
/// with every `PATHEXT` extension (default `.COM;.EXE;.BAT;.CMD`), and any
/// regular file counts; on Unix the file needs an execute bit.
fn find_tool_in(name: &str, path: &OsStr, pathext: Option<&OsStr>) -> Option<PathBuf> {
    let names = candidate_names(name, pathext);
    std::env::split_paths(path).find_map(|dir| {
        names
            .iter()
            .map(|n| dir.join(n))
            .find(|candidate| is_executable(candidate))
    })
}

#[cfg(windows)]
fn candidate_names(name: &str, pathext: Option<&OsStr>) -> Vec<String> {
    let exts = pathext.map_or_else(
        || ".COM;.EXE;.BAT;.CMD".to_owned(),
        |p| p.to_string_lossy().into_owned(),
    );
    let mut names = Vec::new();
    if Path::new(name).extension().is_some() {
        names.push(name.to_owned());
    }
    names.extend(
        exts.split(';')
            .filter(|e| !e.is_empty())
            .map(|e| format!("{name}{e}")),
    );
    names
}

#[cfg(not(windows))]
fn candidate_names(name: &str, _pathext: Option<&OsStr>) -> Vec<String> {
    vec![name.to_owned()]
}

#[cfg(unix)]
fn is_executable(path: &Path) -> bool {
    use std::os::unix::fs::PermissionsExt;
    std::fs::metadata(path).is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
}

#[cfg(not(unix))]
fn is_executable(path: &Path) -> bool {
    std::fs::metadata(path).is_ok_and(|m| m.is_file())
}

/// A spawned tool process. Dropping it kills the process.
#[derive(Debug)]
pub struct ManagedChild {
    child: Child,
    tail: Arc<Mutex<VecDeque<String>>>,
    drain: Option<tokio::task::JoinHandle<()>>,
    merged: Option<AsyncFile>,
}

impl ManagedChild {
    pub fn id(&self) -> Option<u32> {
        self.child.id()
    }

    /// Takes the stdout pipe; `None` after the first call.
    pub fn stdout(&mut self) -> Option<ChildStdout> {
        self.child.stdout.take()
    }

    /// The last (up to five) stderr lines seen so far.
    pub fn stderr_tail(&self) -> Vec<String> {
        self.tail
            .lock()
            .map(|tail| tail.iter().cloned().collect())
            .unwrap_or_default()
    }

    /// Waits for exit. On timeout the process is killed and reaped, and the
    /// result is [`MediaError::Timeout`].
    pub async fn wait_with_timeout(&mut self, timeout: Duration) -> Result<ExitStatus, MediaError> {
        if let Ok(status) = tokio::time::timeout(timeout, self.child.wait()).await {
            let status = status?;
            // Let the drain task see EOF so the tail is complete.
            if let Some(drain) = self.drain.take() {
                let _ = tokio::time::timeout(Duration::from_secs(1), drain).await;
            }
            Ok(status)
        } else {
            let _ = self.child.kill().await;
            Err(MediaError::Timeout)
        }
    }
}

impl Drop for ManagedChild {
    fn drop(&mut self) {
        let _ = self.child.start_kill();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn touch(path: &Path) {
        std::fs::write(path, b"").unwrap();
    }

    fn make_executable(path: &Path) {
        std::fs::write(path, b"#!/bin/sh\n").unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
    }

    #[cfg(unix)]
    fn make_non_executable(path: &Path) {
        use std::os::unix::fs::PermissionsExt as _;
        std::fs::write(path, b"").unwrap();
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o644)).unwrap();
    }

    fn assert_named(found: Option<PathBuf>, dir: &Path, name: &str) {
        let found = found.expect("tool found");
        assert_eq!(found.parent(), Some(dir), "{}", found.display());
        assert!(
            found
                .file_name()
                .is_some_and(|f| f.to_string_lossy().eq_ignore_ascii_case(name)),
            "{}",
            found.display()
        );
    }

    #[test]
    fn tool_names_round_trip() {
        assert_eq!(ToolName::Ffmpeg.as_str(), "ffmpeg");
        assert_eq!(ToolName::Ffprobe.as_str(), "ffprobe");
        assert_eq!(ToolName::Fpcalc.as_str(), "fpcalc");
        assert_eq!(ToolName::from_name("ffmpeg"), Some(ToolName::Ffmpeg));
        assert_eq!(ToolName::from_name("ffprobe"), Some(ToolName::Ffprobe));
        assert_eq!(ToolName::from_name("fpcalc"), Some(ToolName::Fpcalc));
        assert_eq!(ToolName::from_name("vainfo"), None);
        #[cfg(windows)]
        assert_eq!(ToolName::Ffmpeg.binary_name(), "ffmpeg.exe");
        #[cfg(not(windows))]
        assert_eq!(ToolName::Ffmpeg.binary_name(), "ffmpeg");
    }

    #[test]
    fn lookup_reports_configured_paths() {
        let lookup = ToolLookup {
            tools_dir: PathBuf::from("/data/tools"),
            ffmpeg: Some(PathBuf::from("/opt/ffmpeg")),
            ffprobe: None,
            fpcalc: Some(PathBuf::from("/opt/fpcalc")),
        };
        assert_eq!(lookup.configured("ffmpeg"), Some(Path::new("/opt/ffmpeg")));
        assert_eq!(lookup.configured("ffprobe"), None);
        assert_eq!(lookup.configured("fpcalc"), Some(Path::new("/opt/fpcalc")));
        assert_eq!(lookup.configured("vainfo"), None);
    }

    #[test]
    fn explicit_setting_wins_over_provisioned_and_path() {
        let root = tempfile::tempdir().unwrap();
        let tools_dir = root.path().join("tools");
        let path_dir = root.path().join("bin");
        std::fs::create_dir_all(&tools_dir).unwrap();
        std::fs::create_dir_all(&path_dir).unwrap();
        make_executable(&tools_dir.join(ToolName::Ffmpeg.binary_name()));
        make_executable(&path_dir.join(ToolName::Ffmpeg.binary_name()));
        let configured = root.path().join("custom-ffmpeg");
        make_executable(&configured);
        let lookup = ToolLookup {
            tools_dir,
            ffmpeg: Some(configured.clone()),
            ffprobe: None,
            fpcalc: None,
        };
        let path = std::env::join_paths([path_dir]).unwrap();
        assert_eq!(
            find_tool_with("ffmpeg", Some(&lookup), &path, None),
            Some(configured)
        );
    }

    #[cfg(unix)]
    #[test]
    fn non_executable_setting_falls_through_to_provisioned() {
        let root = tempfile::tempdir().unwrap();
        let tools_dir = root.path().join("tools");
        std::fs::create_dir_all(&tools_dir).unwrap();
        make_executable(&tools_dir.join(ToolName::Ffmpeg.binary_name()));
        let configured = root.path().join("custom-ffmpeg");
        make_non_executable(&configured);
        let lookup = ToolLookup {
            tools_dir: tools_dir.clone(),
            ffmpeg: Some(configured),
            ffprobe: None,
            fpcalc: None,
        };
        assert_named(
            find_tool_with("ffmpeg", Some(&lookup), OsStr::new(""), None),
            &tools_dir,
            ToolName::Ffmpeg.binary_name(),
        );
    }

    #[test]
    fn missing_setting_falls_through_to_path() {
        let root = tempfile::tempdir().unwrap();
        let tools_dir = root.path().join("empty-tools");
        let path_dir = root.path().join("bin");
        std::fs::create_dir_all(&path_dir).unwrap();
        make_executable(&path_dir.join(ToolName::Ffmpeg.binary_name()));
        let lookup = ToolLookup {
            tools_dir,
            ffmpeg: Some(root.path().join("missing-ffmpeg")),
            ffprobe: None,
            fpcalc: None,
        };
        let path = std::env::join_paths([path_dir.clone()]).unwrap();
        assert_named(
            find_tool_with("ffmpeg", Some(&lookup), &path, None),
            &path_dir,
            ToolName::Ffmpeg.binary_name(),
        );
    }

    #[test]
    fn provisioned_copy_beats_path() {
        let root = tempfile::tempdir().unwrap();
        let tools_dir = root.path().join("tools");
        let path_dir = root.path().join("bin");
        std::fs::create_dir_all(&tools_dir).unwrap();
        std::fs::create_dir_all(&path_dir).unwrap();
        make_executable(&tools_dir.join(ToolName::Ffmpeg.binary_name()));
        make_executable(&path_dir.join(ToolName::Ffmpeg.binary_name()));
        let lookup = ToolLookup {
            tools_dir: tools_dir.clone(),
            ffmpeg: None,
            ffprobe: None,
            fpcalc: None,
        };
        let path = std::env::join_paths([path_dir]).unwrap();
        assert_named(
            find_tool_with("ffmpeg", Some(&lookup), &path, None),
            &tools_dir,
            ToolName::Ffmpeg.binary_name(),
        );
    }

    #[test]
    fn no_lookup_matches_the_path_lookup() {
        let path_dir = tempfile::tempdir().unwrap();
        make_executable(&path_dir.path().join(ToolName::Ffmpeg.binary_name()));
        let path = std::env::join_paths([path_dir.path()]).unwrap();
        assert_named(
            find_tool_with("ffmpeg", None, &path, None),
            path_dir.path(),
            ToolName::Ffmpeg.binary_name(),
        );
        assert_eq!(find_tool_with("ffprobe", None, &path, None), None);
    }

    #[cfg(windows)]
    #[test]
    fn provisioned_dir_finds_windows_exe() {
        let dir = tempfile::tempdir().unwrap();
        make_executable(&dir.path().join("ffmpeg.exe"));
        let lookup = ToolLookup {
            tools_dir: dir.path().to_path_buf(),
            ffmpeg: None,
            ffprobe: None,
            fpcalc: None,
        };
        assert_named(
            find_tool_with("ffmpeg", Some(&lookup), OsStr::new(""), None),
            dir.path(),
            "ffmpeg.exe",
        );
    }

    #[cfg(unix)]
    #[test]
    fn finds_executable_and_skips_non_executable() {
        use std::os::unix::fs::PermissionsExt as _;
        let (a, b) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        touch(&a.path().join("ffmpeg"));
        std::fs::set_permissions(
            a.path().join("ffmpeg"),
            std::fs::Permissions::from_mode(0o644),
        )
        .unwrap();
        touch(&b.path().join("ffmpeg"));
        std::fs::set_permissions(
            b.path().join("ffmpeg"),
            std::fs::Permissions::from_mode(0o755),
        )
        .unwrap();
        let path = std::env::join_paths([a.path(), b.path()]).unwrap();
        assert_eq!(
            find_tool_in("ffmpeg", &path, None),
            Some(b.path().join("ffmpeg"))
        );
        assert_eq!(find_tool_in("ffprobe", &path, None), None);
    }

    #[cfg(windows)]
    #[test]
    fn finds_tool_with_pathext() {
        let dir = tempfile::tempdir().unwrap();
        touch(&dir.path().join("ffmpeg.exe"));
        let path = std::env::join_paths([dir.path()]).unwrap();
        assert_eq!(
            find_tool_in("ffmpeg", &path, Some(OsStr::new(".COM;.EXE"))),
            Some(dir.path().join("ffmpeg.EXE"))
        );
    }

    #[cfg(windows)]
    #[test]
    fn finds_tool_with_pathext_case_insensitively() {
        let dir = tempfile::tempdir().unwrap();
        touch(&dir.path().join("ffmpeg.EXE"));
        let path = std::env::join_paths([dir.path()]).unwrap();
        assert!(find_tool_in("ffmpeg", &path, Some(OsStr::new(".exe"))).is_some());
    }

    #[cfg(windows)]
    #[test]
    fn missing_pathext_defaults() {
        let dir = tempfile::tempdir().unwrap();
        touch(&dir.path().join("fpcalc.exe"));
        let path = std::env::join_paths([dir.path()]).unwrap();
        assert!(find_tool_in("fpcalc", &path, None).is_some());
        assert!(find_tool_in("ffprobe", &path, None).is_none());
    }
}

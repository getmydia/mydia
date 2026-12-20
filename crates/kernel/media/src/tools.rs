//! Locating ffmpeg/ffprobe and owning the processes spawned from them.

use std::collections::VecDeque;
use std::ffi::{OsStr, OsString};
use std::path::{Path, PathBuf};
use std::process::{ExitStatus, Stdio};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use tokio::io::{AsyncBufReadExt, AsyncReadExt, BufReader};
use tokio::process::{Child, ChildStdout, Command};

use crate::MediaError;

/// Lines of stderr kept per child.
const STDERR_KEEP: usize = 5;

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

    /// Finds `ffmpeg` and `ffprobe` on `PATH`.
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

        Ok(ManagedChild { child, tail, drain })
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
                stderr_tail: child.stderr_tail(),
            })
        }
    }
}

fn find_on_path(name: &'static str) -> Result<PathBuf, MediaError> {
    find_tool(name).ok_or(MediaError::ToolMissing(name))
}

/// The first `name` executable on `PATH`. On Windows each entry is tried
/// with every `PATHEXT` extension (default `.COM;.EXE;.BAT;.CMD`), and any
/// regular file counts; on Unix the file needs an execute bit.
pub fn find_tool(name: &str) -> Option<PathBuf> {
    let path = std::env::var_os("PATH")?;
    let pathext = std::env::var_os("PATHEXT");
    find_tool_in(name, &path, pathext.as_deref())
}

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

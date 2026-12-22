//! Terminates rqbit when the server dies without stopping it (SIGKILL, an
//! abort, the OOM killer).
//!
//! A small `sh` holds the read end of a pipe whose only write end is here.
//! The kernel closes that end however the server dies, and the shell then
//! terminates the recorded pid, unless it is gone or belongs to another
//! process by now. A parent-death signal would not do: `vpn-exec` carries
//! file capabilities, and the kernel clears that signal when it execs one.
//!
//! Without `sh` (Windows) there is no watchdog; the pid file is the backstop.

use tokio::process::ChildStdin;

use super::process;

/// `$1` is the KILL delay in tenths of a second. A start time of `-` means
/// the platform has no `/proc`, where only the pid can be checked.
#[cfg(unix)]
const SCRIPT: &str = r#"
trap '' INT HUP TERM
read -r pid start || exit 0
while read -r _; do :; done
alive() {
  if [ "$start" = - ]; then kill -0 "$pid" 2>/dev/null; return; fi
  stat=$(cat "/proc/$pid/stat" 2>/dev/null) || return 1
  set -- ${stat##*) }
  [ "$1" != Z ] && [ "${20}" = "$start" ]
}
left=$1
alive || exit 0
kill -TERM "$pid" 2>/dev/null
while [ "$left" -gt 0 ]; do
  sleep 0.1
  alive || exit 0
  left=$((left - 1))
done
kill -KILL "$pid" 2>/dev/null
"#;

pub(super) struct Watchdog {
    stdin: ChildStdin,
}

impl Watchdog {
    #[cfg(unix)]
    pub(super) fn spawn() -> Option<Self> {
        let tenths = (super::engine::KILL_WAIT.as_millis() / 100).to_string();
        let mut command = tokio::process::Command::new("sh");
        command
            .args(["-c", SCRIPT, "mydia-rqbit-watchdog", &tenths])
            .env_clear()
            .current_dir("/")
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            // Not killed with the server's group or on drop: its whole
            // purpose is to outlive this process for a moment.
            .process_group(0)
            .kill_on_drop(false);
        if let Some(path) = std::env::var_os("PATH") {
            command.env("PATH", path);
        }
        match command.spawn() {
            Ok(mut child) => child.stdin.take().map(|stdin| Self { stdin }),
            Err(error) => {
                tracing::warn!(%error, "could not start the rqbit watchdog; rqbit may survive a killed server until the next start");
                None
            }
        }
    }

    #[cfg(not(unix))]
    pub(super) fn spawn() -> Option<Self> {
        None
    }

    /// Names the process to terminate.
    pub(super) async fn watch(&mut self, pid: u32) {
        use tokio::io::AsyncWriteExt as _;
        let started = process::start_time(pid).unwrap_or_else(|| "-".to_owned());
        if let Err(error) = self
            .stdin
            .write_all(format!("{pid} {started}\n").as_bytes())
            .await
        {
            tracing::warn!(%error, "could not arm the rqbit watchdog");
        }
    }
}

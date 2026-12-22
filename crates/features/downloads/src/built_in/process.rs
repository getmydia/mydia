//! Signals and `/proc` lookups for a child known only by its pid.

use std::process::ExitStatus;
use std::time::Duration;

const POLL: Duration = Duration::from_millis(50);

/// The status Elixir's port reports: the exit code, or `128 + signal`.
pub(super) fn exit_code(status: ExitStatus) -> i32 {
    #[cfg(unix)]
    {
        use std::os::unix::process::ExitStatusExt as _;
        if let Some(signal) = status.signal() {
            return 128 + signal;
        }
    }
    status.code().unwrap_or(-1)
}

/// `/proc/<pid>/stat` from field 3 on. The command name (field 2) may hold
/// spaces and parentheses, so fields are counted after its last `") "`.
fn stat_fields(pid: u32) -> Option<Vec<String>> {
    let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
    let (_, fields) = stat.rsplit_once(") ")?;
    Some(fields.split_whitespace().map(ToOwned::to_owned).collect())
}

/// Field 22, the start time in clock ticks since boot.
pub(super) fn start_time(pid: u32) -> Option<String> {
    stat_fields(pid)?.get(19).cloned()
}

/// `"<pid> <start time>"`, so a pid reused by an unrelated process is never
/// signalled.
#[must_use]
pub fn pid_file_contents(pid: u32) -> String {
    match start_time(pid) {
        Some(started) => format!("{pid} {started}"),
        None => pid.to_string(),
    }
}

/// The pid `contents` names when it is still the same process and its command
/// line mentions `program`.
pub(super) fn verify_pid_file(contents: &str, program: &str) -> Option<u32> {
    let mut fields = contents.split_whitespace();
    let (pid, started) = (fields.next()?, fields.next()?);
    if fields.next().is_some() {
        return None;
    }
    let pid: u32 = pid.parse().ok()?;
    if start_time(pid)? != started {
        return None;
    }
    let cmdline = std::fs::read(format!("/proc/{pid}/cmdline")).ok()?;
    String::from_utf8_lossy(&cmdline)
        .contains(program)
        .then_some(pid)
}

/// Whether the process is gone. A zombie has exited and only awaits reaping.
#[must_use]
pub fn gone(pid: u32) -> bool {
    stat_fields(pid).is_none_or(|fields| fields.first().is_some_and(|state| state == "Z"))
}

pub(super) async fn wait_gone(pid: u32, limit: Duration) -> bool {
    tokio::time::timeout(limit, async {
        while !gone(pid) {
            tokio::time::sleep(POLL).await;
        }
    })
    .await
    .is_ok()
}

#[cfg(unix)]
fn signal(pid: u32, signal: rustix::process::Signal) {
    if let Some(pid) = i32::try_from(pid)
        .ok()
        .and_then(rustix::process::Pid::from_raw)
        && let Err(error) = rustix::process::kill_process(pid, signal)
        && error != rustix::io::Errno::SRCH
    {
        tracing::warn!(%error, "could not signal rqbit");
    }
}

pub(super) fn terminate(pid: u32) {
    #[cfg(unix)]
    signal(pid, rustix::process::Signal::TERM);
    #[cfg(not(unix))]
    let _ = pid;
}

pub(super) fn kill(pid: u32) {
    #[cfg(unix)]
    signal(pid, rustix::process::Signal::KILL);
    #[cfg(not(unix))]
    let _ = pid;
}

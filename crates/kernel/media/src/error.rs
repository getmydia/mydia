use mydia_core::error::{Classify, ErrorKind};

#[derive(Debug, thiserror::Error)]
pub enum MediaError {
    /// `ffmpeg` or `ffprobe` is not on `PATH`.
    #[error("{0} was not found on PATH")]
    ToolMissing(&'static str),
    /// ffprobe ran but its answer was unusable.
    #[error("ffprobe: {0}")]
    Probe(String),
    #[error("io error: {0}")]
    Io(#[from] std::io::Error),
    #[error("the process did not finish in time")]
    Timeout,
    /// The process exited unsuccessfully; carries its exit code and the last
    /// stderr lines. `exit_code` matches Elixir's `System.cmd/3` status (on
    /// Unix a signal is `128 + signal`).
    #[error("process failed with exit code {exit_code}: {}", stderr_tail.join(" | "))]
    Failed {
        exit_code: i32,
        stderr_tail: Vec<String>,
    },
}

impl Classify for MediaError {
    fn kind(&self) -> ErrorKind {
        match self {
            Self::ToolMissing(_) | Self::Timeout => ErrorKind::Unavailable,
            Self::Probe(_) => ErrorKind::Invalid,
            Self::Io(_) | Self::Failed { .. } => ErrorKind::Internal,
        }
    }
}

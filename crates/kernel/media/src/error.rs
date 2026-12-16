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
    /// The process exited unsuccessfully; carries the last stderr lines.
    #[error("process failed: {}", stderr_tail.join(" | "))]
    Failed { stderr_tail: Vec<String> },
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

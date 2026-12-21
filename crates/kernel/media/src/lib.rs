//! ffmpeg and ffprobe processes, HTTP byte ranges and test-media synthesis.
//!
//! Every child process is owned by a [`ManagedChild`] whose `Drop` kills it,
//! so none outlives the request or session that started it.

mod error;
pub mod mime;
mod probe;
pub mod range;
#[cfg(feature = "test-support")]
pub mod synth;
mod tools;

pub use error::MediaError;
pub use probe::{Probe, SubtitleTrack, keyframe_before, probe, resolution_label};
pub use tools::{
    ManagedChild, Tool, ToolLookup, ToolName, Tools, configure_tools, current_tool_lookup,
    exit_code, find_tool, find_tool_with,
};

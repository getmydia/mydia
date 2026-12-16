//! HLS: the audio track selector the remuxer shares (Task 12), the stream
//! plan, ffmpeg arguments, hardware acceleration, tonemapping and the
//! segment grid (Task 15), and sessions with their routes (Task 16).

pub mod access;
pub(crate) mod api;
pub mod args;
pub mod audio;
pub mod files;
pub mod hwaccel;
pub mod manager;
pub mod plan;
pub mod segments;
pub(crate) mod session;
pub mod tonemap;

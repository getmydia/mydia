//! HLS support: the audio track selector the remuxer shares (Task 12), the
//! stream plan, ffmpeg arguments, hardware acceleration, tonemapping and
//! the segment grid (Task 15).

pub mod args;
pub mod audio;
pub mod hwaccel;
pub mod plan;
pub mod segments;
pub mod tonemap;

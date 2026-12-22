//! Automatic subtitle re-sync primitives.
//!
//! Two responsibilities, both wrapping a library rather than a binary:
//! [`align`] over `ilass`, and [`vad`] (`voice_spans_from_pcm`) over
//! `webrtc-vad`. Originally the Rustler NIF for mydia; the NIF entry point was
//! removed and the library functions are exposed directly.

pub mod align;
pub mod vad;

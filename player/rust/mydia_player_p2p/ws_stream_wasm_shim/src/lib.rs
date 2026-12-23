//! Re-exports `ws_stream_wasm` 0.8 as 0.7. See `Cargo.toml` for why.

#[cfg(target_arch = "wasm32")]
pub use upstream::*;

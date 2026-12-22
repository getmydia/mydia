//! Prowlarr's own Cardigann engine, run as a WebAssembly guest
//! (`Mydia.Indexers.Cardigann.Wasm`).

mod host;

pub use host::{GuestHost, HostOptions, HostReport};

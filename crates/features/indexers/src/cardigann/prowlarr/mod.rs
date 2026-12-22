//! Prowlarr's own Cardigann engine, run as a WebAssembly guest
//! (`Mydia.Indexers.Cardigann.Wasm`).

mod artifact;
mod delivery;
mod host;

pub use artifact::Artifact;
pub use delivery::{Delivery, DeliveryError};
pub use host::{GuestHost, HostOptions, HostReport};

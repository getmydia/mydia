//! Prowlarr's own Cardigann engine, run as a WebAssembly guest
//! (`Mydia.Indexers.Cardigann.Wasm`).
//!
//! `source` gets the compiled engine from `delivery`, which downloads the file
//! that `artifact` pins, and loads it into an `adapter`. That runs searches and
//! grabs, at most as many at once as `slots` allows, translating with `codec`
//! and answering the guest's requests with `host`.
//!
//! The guest reaches public addresses only. Mydia checks where a name leads
//! before it connects, and connects to the address it checked. Behind an HTTP
//! proxy that covers less: the proxy is given the name and looks it up itself,
//! so what it connects to is for the proxy's own rules to limit.

mod adapter;
mod artifact;
mod codec;
mod delivery;
mod host;
mod slots;
mod source;

pub use adapter::{
    EngineKind, EngineRequest, EngineRun, GrabFailure, LoadedEngine, ProwlarrAdapter,
};
pub use artifact::Artifact;
pub use codec::guest_settings;
pub use delivery::{Delivery, DeliveryError};
pub use host::{GuestHost, HostOptions, HostReport, LoginStage};
pub use slots::Slots;
pub(crate) use source::ENGINE_PATH_VAR;
pub use source::ProwlarrSource;

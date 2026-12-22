//! Prowlarr's own Cardigann engine, run as a WebAssembly guest
//! (`Mydia.Indexers.Cardigann.Wasm`).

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

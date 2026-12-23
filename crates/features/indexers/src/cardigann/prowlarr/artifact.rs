//! Which compiled engine this build runs
//! (`Mydia.Indexers.Cardigann.Wasm.Artifact`).

use std::collections::BTreeMap;
use std::env::consts::{ARCH, OS};

use serde::Deserialize;

use super::DeliveryError;

/// Written when the engine is published, and committed with the change that
/// needed a new one.
const PIN: &str = include_str!("../../../../../shared/cardigann_guest/ARTIFACT.toml");

const RELEASES: &str = "https://github.com/getmydia/mydia/releases/download";

/// The one file this build accepts as its engine. Wasmtime only loads code
/// compiled by the same version with the same settings, so the name carries
/// all of that and a new build never picks up an old file.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Artifact {
    pub file_name: String,
    /// The file, gzipped.
    pub url: String,
    /// Of the file as it is on disk, not of the download.
    pub sha256: String,
}

#[derive(Deserialize)]
struct Pin {
    guest: String,
    wasmtime: String,
    config: u32,
    /// By platform.
    sha256: BTreeMap<String, String>,
}

impl Artifact {
    /// The compiled-in pin for the running platform.
    pub fn pinned() -> Result<Self, DeliveryError> {
        Self::from_pin(PIN, OS, ARCH)
    }

    /// `os` and `arch` are named as in [`std::env::consts`].
    pub fn from_pin(toml: &str, os: &str, arch: &str) -> Result<Self, DeliveryError> {
        let pin: Pin = toml::from_str(toml).map_err(|_| DeliveryError::NoPin)?;
        if pin.guest.is_empty() || pin.sha256.is_empty() {
            return Err(DeliveryError::NoPin);
        }
        let platform = format!("{os}-{arch}");
        let Some(sha256) = pin.sha256.get(&platform) else {
            return Err(DeliveryError::UnsupportedPlatform(platform));
        };
        let version = format!("{}-wasmtime{}-cfg{}", pin.guest, pin.wasmtime, pin.config);
        let file_name = format!("cardigann-{version}-{platform}.cwasm");
        Ok(Self {
            url: format!("{RELEASES}/cardigann-cwasm-{version}/{file_name}.gz"),
            file_name,
            sha256: sha256.clone(),
        })
    }
}

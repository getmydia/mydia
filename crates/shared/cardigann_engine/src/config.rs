//! The one wasmtime configuration, shared by the server and `precompile`.

use wasmtime::Config;

use crate::LoadError;

/// Part of every compiled file's name. A compiled file loads only into an
/// engine configured like the one that wrote it, so bump this whenever
/// [`config`] changes in a way that affects compiled code.
pub const CONFIG_VERSION: u32 = 1;

/// The engine configuration. `None` configures the host, `Some(triple)`
/// compiles for another machine.
///
/// Naming a target, even the host's own, stops wasmtime from using the CPU
/// features it finds on this machine, so the file runs on every CPU of that
/// architecture.
pub fn config(target: Option<&str>) -> Result<Config, LoadError> {
    let mut config = Config::new();
    config.wasm_component_model(true);
    config.epoch_interruption(true);
    if let Some(target) = target {
        config
            .target(target)
            .map_err(|error| LoadError::Incompatible(format!("{error:#}")))?;
    }
    Ok(config)
}

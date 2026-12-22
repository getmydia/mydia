# Shared crates

Copied from `mydia/native` at commit `446ce771ce1272d1e3186d307da61e11c56ce1a9`.
Drift is reconciled when the repositories merge. `mydia_p2p_core` must stay
protocol-identical to the player's copy.

Local changes: `mydia_subsync` is an `rlib` with the Rustler NIF entry point
removed. `cardigann_guest` builds for `wasm32-wasip2` and is excluded from the
workspace. `mydia_media_names` was removed after the shared
`mydia_release_parser` crate replaced it across the port. `mydia_p2p_core`'s
integration tests use this repo's one-binary layout (`autotests = false`,
`tests/main.rs`, `use crate::support;`), and its `src/lib.rs` test module keeps
Rust-only regression tests for current-connection type announcements.

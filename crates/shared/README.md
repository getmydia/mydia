# Shared crates

The crates that the player, the plugins or the Cardigann guest share with the
server. This is the only copy on `master`; the `elixir` branch keeps its own
under `native/`.

| Crate | Used by |
| --- | --- |
| `mydia_p2p_core` | the server (`remote_access`) and the player |
| `mydia_plugin_sdk`, `mydia_plugin_macros` | the plugin guests in `plugins/` and the test fixtures |
| `mydia_media_names` | the player; the server uses `mydia_release_parser` |
| `mydia_release_parser` | the server's release and file name parsing |
| `mydia_subsync` | the server (`subtitles`), as an `rlib` |
| `cardigann_engine` | the server (`indexers`): runs the guest below in wasmtime |
| `cardigann_guest` | the .NET guest, built for `wasm32-wasip2` ([README](cardigann_guest/README.md)) |

`cardigann_guest`, `mydia_media_names` and the plugin SDK's `examples` are
outside the root workspace. `mydia_p2p_core` must stay protocol-identical to
the copy on the `elixir` branch while 0.21 servers are in use. Its integration
tests use this repository's one-binary layout (`autotests = false`,
`tests/main.rs`, `use crate::support;`).

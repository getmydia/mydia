# webhook_notifier

The bundled Mydia webhook notifier plugin. It sends to Discord, ntfy or a custom
webhook, and is a worked example of a plugin built on the
[SDK](../../crates/shared/mydia_plugin_sdk). What a plugin exports and imports is
documented under [Guest exports](../../docs/plugins/reference/guest-exports.md) and
[Host functions](../../docs/plugins/reference/host-functions.md).

## Building

To build the guest:

```sh
rustup target add wasm32-wasip2   # once
cargo build --release --target wasm32-wasip2
```

The guest is a WebAssembly **component** built for `wasm32-wasip2` against the
canonical WIT contract. All its network access goes through the imported
`http-request` host function.

## Linting

The pre-commit hook runs `scripts/check-plugins.sh` (fmt + clippy against
`wasm32-wasip2`) on any change to a `.rs` file under `plugins/` or
`plugins-extra/`, using the devenv shell's pinned Rust toolchain
(`rust-toolchain.toml`) rather than a host rustup. Run it manually from inside
the devenv shell:

```sh
devenv shell -- scripts/check-plugins.sh        # fmt --check + clippy -D warnings
devenv shell -- scripts/check-plugins.sh --fix  # rewrite formatting
```

(Without devenv, `scripts/check-plugins.sh` also works against a host rustup that
has the `wasm32-wasip2` target installed.)

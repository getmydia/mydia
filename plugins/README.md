# Bundled plugin guests

Guests are wasip2 **components** (WIT `mydia:plugin@1.8.0`, built on the
`mydia-plugin-sdk` crate and the `#[mydia_plugin_sdk::plugin]` macro), which the
host runs with wasmtime (`crates/features/plugins/src/wasm_runtime.rs`).

## Design rule: the host owns shared nouns, the plugin owns behaviour

Before designing a plugin or extending the WIT contract, read
[What the host owns and what a plugin owns](../docs/plugins/explanation/plugin-model.md#what-the-host-owns-and-what-a-plugin-owns).
In short, anything the admin UI, a profile page, another feature or another
plugin must see is stored by the host and written through the contract. That
covers watch state, account links, sync runs, health, secrets and instances.
Protocol logic and the plugin's own working state stay in the guest. A plugin
never keeps the only copy of a host noun in KV, new nouns are generic rather
than service-named, and the host renders all UI from declarative steps.

## Bundled guests

| Guest | What it does |
|---|---|
| `simkl_sync` | Two-way watched-state and list sync with Simkl, per user. |
| `webhook_notifier` | Discord, ntfy and custom webhooks on library events. |
| `plex` | Plex media servers: sign-in, server discovery, library refresh, two-way watched sync, Plex Home profiles. Multi-instance. |

## Building the guests

Inside the devenv shell the Rust toolchain already has `wasm32-wasip2` and
`wasm-tools`. The server embeds the built components from
`crates/features/plugins/bundled/`, which are committed. After changing a guest,
build it from the repository root and copy the result there. Its manifest is
`<name>.json` in the same directory; edit that copy, there is no other:

```bash
cargo build --release --target wasm32-wasip2 \
  --manifest-path plugins/<name>/Cargo.toml
cp plugins/<name>/target/wasm32-wasip2/release/<name>.wasm \
  crates/features/plugins/bundled/
```

The runtime limits, and what the sandbox does and does not enforce, are listed
in [Limits](../docs/plugins/reference/limits.md); the reasoning is in
[The plugin model](../docs/plugins/explanation/plugin-model.md). One guest-side
trap to know about: a guest that writes to denied stderr on a trap trips a
wasmtime-wasi sync `block_on` panic, so use `panic = "abort"` or
`process::abort()` to make guests trap cleanly.

## The guest WASI version is pinned to the Rust toolchain

A wasip2 component's imported WASI world version tracks the Rust toolchain
version. rustc 1.96 emits `wasi 0.2.6`, and the pinned 1.97 emits `0.2.9`. The
runtime host is wasmtime 51, which implements
`wasi:cli/command@0.2.12`, so both worlds link today.

A guest built with a too-new Rust fails to instantiate, and the server reports
that the plugin requires a newer Mydia host. The message points at the host and
manifest rather than at the real cause.

The Rust version is pinned in one place, `rust-toolchain.toml`. devenv, the
Android nix shell, the `Dockerfile` and cargokit all read it, and the "Rust
toolchain pin" check in `nix/ci/guards.nix` fails the build if another file pins a
version. The file's header explains what a `channel` bump moves on
both the guest and host side. Re-run the plugin tests after any bump.

To diagnose, this shows the emitted WASI version. Run it inside the devenv shell,
which provides `wasm-tools` (`devenv.nix`):

```bash
cd plugins/<g> && cargo build --release --target wasm32-wasip2 \
  && wasm-tools component wit target/wasm32-wasip2/release/<g>.wasm | grep wasi
```

Raising the ceiling means bumping wasmtime.

## Plugins that are not bundled

Everything under `plugins/` ships in the Mydia image. Plugins that operators
install from the official index instead live in `plugins-extra/`; see
`plugins-extra/README.md` for their layout and how they are published.

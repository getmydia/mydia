# Extra plugins

Plugins here are published to the official index at
`https://plugins.mydia.dev/index.json` and installed by operators from
Admin > System > Plugins. They are **not** part of the Mydia image.

Their settings can also come from the environment, for example for the
Assistant:

```bash
PLUGIN_0_SLUG=assistant
PLUGIN_0_SETTINGS='{"base_url":"https://api.openai.com/v1","api_key":"sk-...","model":"gpt-4.1-mini","shelf_model":"gpt-4.1-nano"}'
```

`shelf_enabled` (`On` or `Off`) and `shelf_model` control the Assistant's Picked for you suggestions.

`plugins/` is different: its built components are committed to
`crates/features/plugins/bundled/`, compiled into the server, and enabled
automatically. Nothing under `plugins-extra/` goes into the server.

## Layout

Each plugin is its own cargo crate:

    plugins-extra/<crate>/
      Cargo.toml       # cdylib, depends on ../../crates/shared/mydia_plugin_sdk
      Cargo.lock
      manifest.json    # the plugin manifest (docs/plugins/reference/manifest.md)
      src/lib.rs

The crate directory name must match the built artifact name
(`target/wasm32-wasip2/release/<crate>.wasm`).

## Publishing

Bump `version` in `manifest.json`, merge, then push a tag:

    git tag plugins-v2026.10.1 && git push origin plugins-v2026.10.1

`.github/workflows/plugins-publish.yml` builds and tests every crate here with
the toolchain from `rust-toolchain.toml`, generates the index with
`scripts/build_plugin_index.py`, deploys it to the `mydia-plugins` Cloudflare
Pages project, and attaches the packages to a GitHub Release for the tag.

The workflow signs `index.json` with the `MINISIGN_SECRET_KEY` repo secret; Mydia verifies it against the public key compiled into the server (`OFFICIAL_PUBLIC_KEY` in `crates/features/plugins/src/signature.rs`, the same key as `official.pub` here) and refuses an unsigned index. Rotating that key means shipping a Mydia release with the new public key first.

Every publish replaces the whole site, so only the current version of each
plugin is downloadable. Installed plugins are unaffected: their bytes live in
the database.

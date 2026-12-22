# Contributing to Mydia

Mydia Server is written in Rust, its web UI in TypeScript, the player in Flutter
and the plugins in Rust. The Elixir server it replaced (0.21 and earlier) is on
the `elixir` branch, which only takes fixes for 0.21 and the metadata relay.

Set up a checkout with [Development Setup](docs/contributing/setup.md). The
architecture and the rules for each part are in [`AGENTS.md`](AGENTS.md).

## Checks

| Part | Run | What it does |
|---|---|---|
| Server and web UI | `./dev check` | rustfmt, Clippy, Biome, Rust and web tests |
| One crate | `./dev test -p mydia-downloads` | cargo-nextest |
| Browser tests | `./dev web-e2e` | Playwright against a real server |
| Player and other crates | `scripts/check-rust.sh` | rustfmt and Clippy outside the server workspace |
| Plugins | `scripts/check-plugins.sh` | rustfmt, Clippy and tests of the wasm plugins |
| Player | `./dev player test` | the Flutter suite |
| Player against a server | `./dev player e2e` | NixOS VM test, needs KVM |

CI runs all of them. Warnings fail.

Fix a lint finding in the code. An exception is acceptable when the tool cannot
see something, stated as a rule or a one-line reason at the spot. A list of
findings to deal with later is not.

## No Elixir

CI fails if an Elixir file appears outside `parity/`, which holds the scripts
that record the Elixir server's behaviour for comparison.

## Compatibility code

If code is deprecated, delete it. Code that reads old data or old configuration
is not deprecated. Mark it `COMPAT:` and state what old input it accepts, where
that input comes from, and what breaks for a user if it is removed.

## Translations

Interface translations are written on Weblate, not in pull requests: see
[`TRANSLATING.md`](TRANSLATING.md). When you change text in the web UI, run
`pnpm -C web i18n:extract`; [`web/i18n/README.md`](web/i18n/README.md) has the
conventions.

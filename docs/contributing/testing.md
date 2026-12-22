# Testing

## Server

Rust tests run with [cargo-nextest](https://nexte.st):

```bash
./dev test                                             # everything
./dev test -p mydia-downloads                          # one crate
./dev test -p mydia-downloads --test integration queue:: # one test file
```

Database tests always run on SQLite, and also on PostgreSQL when a server
answers. Start one with `devenv up -d postgres`. Tests that need ffmpeg skip
without it, unless `MYDIA_REQUIRE_FFMPEG=1` is set, as it is in the dev shell
and in CI.

Each crate builds its integration tests as one binary: add a new file to the
crate's `tests/main.rs`.

## Web UI

```bash
./dev web-test   # Vitest
./dev web-e2e    # Playwright against a real server
```

See [Browser Testing](e2e-testing.md).

## Player

```bash
./dev player test   # the Flutter suite
./dev player e2e    # server, relay and player in NixOS VMs (needs KVM)
```

## Comparing with the Elixir server

`parity/` records how the Elixir server behaves. The scripts that run both
servers side by side need a checkout of the `elixir` branch and run locally, not in CI.
[`AGENTS.md`](https://github.com/getmydia/mydia/blob/master/AGENTS.md) lists them.

## Continuous integration

`ci.yml` runs on every push and pull request. Nix builds the checks for the
player, the plugins and the sites, and `ci-server.yml` runs the server and web
UI checks with Cargo and pnpm. `ci-docker.yml` builds the image, starts it, and
publishes it as `master-<commit>`; `master` moves to it once the Linux checks pass.

# Development Setup

Set up a local development environment for Mydia.

The development environment is built on [devenv.sh](https://devenv.sh) (a
Nix-based, declarative dev environment) and loaded per git worktree through
[direnv](https://direnv.net). Server, web UI and tests run natively, without a
dev container. Each worktree has its own ports, database and build output, so
several can run at once.

> Docker is still used for the production image (`Dockerfile`) and the
> metadata relay, but **not** for day-to-day development. The player E2E
> suite is a NixOS VM test (`./dev player e2e`, which needs KVM).

## Prerequisites

- **Nix**: https://nixos.org/download (the Determinate Systems installer works well)
- **devenv**: `nix profile install nixpkgs#devenv`
- **direnv**: https://direnv.net (install + hook into your shell)
- **Git**

Your user must be a Nix **trusted user** (devenv requires it). If `devenv shell`
fails with `ignoring the client-specified setting 'system' … you are not a
trusted user`, add yourself:

```bash
echo "extra-trusted-users = $USER" | sudo tee -a /etc/nix/nix.custom.conf
sudo systemctl restart nix-daemon   # or: sudo launchctl kickstart -k system/org.nixos.nix-daemon (macOS)
```

## Quick Start

```bash
git clone https://github.com/getmydia/mydia.git
cd mydia

# Load the environment for this worktree (one time). The first build downloads
# the toolchain and can take a while.
direnv allow

# Start the server, the web UI's dev server and PostgreSQL
./dev up
```

Entering the shell prints this worktree's ports. Open the Vite address
(`VITE_PORT`) for the web UI with live reload; the server itself listens on
`PORT`. The ports are derived from the worktree path, so they stay the same
across restarts and differ between worktrees.

If you don't use direnv, run commands through `devenv shell` directly, or just
use the `./dev` wrapper (it loads the environment for each command).

## Per-worktree ports and overrides

To pin a port, copy `devenv.local.nix.example` to `devenv.local.nix`
(git-ignored) and re-enter the shell. The other ports follow `PORT`.

## PostgreSQL

The server uses SQLite by default. `./dev up` also starts this worktree's
PostgreSQL, which the database tests use. To run the server on it:

```bash
DATABASE_TYPE=postgres ./dev up
```

## The `./dev` script

`./dev` wraps the common commands and loads the environment for each. Run it
without arguments for the full list.

```bash
./dev up -d          # start in the background
./dev logs mydia     # recent server output
./dev down           # stop
./dev check          # format, lint and test the server and web UI
./dev user add you@example.com you --role admin
```

## Git hooks

Pre-commit hooks are defined in `devenv.nix` and installed when you enter the
shell. They check Rust, web and Dart formatting, the plugins, and the lint rules
shared by every crate.

## Player (Flutter)

```bash
./dev flutter <args>   # Run a flutter command in player/
./dev player setup     # Install deps + run code generation
./dev player build     # Build the web player to player/build/web
./dev player icons     # Regenerate web icons from assets/*.svg (--check verifies)
./dev player logs      # Show recent build_runner (codegen) process logs
```

The server serves the built web player at `/player`. After
`./dev player build`, restart it with `./dev restart`. Start the code generator
for GraphQL and Riverpod with `devenv processes start flutter-codegen`.

Android builds use the player's own Nix flake (not devenv):

```bash
./dev player android build   # Build release APK
./dev player android shell   # nix develop shell in player/
```

macOS app builds use the host toolchain (not devenv, not the flake): Xcode and
CocoaPods are Apple-licensed SDKs Nix cannot provide, and cargokit builds the
Rust p2p core via `rustup`:

```bash
./dev player macos run                  # Debug build + run, hot reload
./dev player macos build                # Release build
./dev player macos run --skip-codegen   # Reuse existing build_runner output
```

Requires **full Xcode** (the Command Line Tools alone cannot build app bundles),
CocoaPods (`pod`), Flutter, and rustup on the host; `./dev` preflights all four
and tells you how to fix whichever is missing. Release output lands in
`player/build/macos/Build/Products/Release/Mydia Player.app`.

## Project structure

```
crates/     Rust: kernel, features, shared crates, server and relay
web/        web UI (TypeScript)
player/     Flutter player
plugins/    WebAssembly plugins
parity/     records of the Elixir server's behaviour
nix/        flake checks and packages
docs/       this documentation
```

## Next Steps

- [Testing](testing.md) - Unit and integration testing
- [E2E Testing](e2e-testing.md) - Browser-based testing
- [Architecture](architecture.md) - System design overview

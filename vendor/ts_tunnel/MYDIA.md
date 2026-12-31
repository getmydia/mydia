# ts_tunnel, patched

The WireGuard layer of the `tailscale` crate, copied from the 0.8.1 release on
crates.io (without its `examples/`) and used in its place through
`[patch.crates-io]` in the root `Cargo.toml`.

## Why

A Tailscale client that has no confirmed direct path to the server sends the
same packets over UDP and through a relay, so its handshake initiation can
arrive twice. The released crate answers both copies and keeps only the
session of the second one. The client uses the first, so everything it sends is
dropped (`session not found` in the log) until it starts another handshake.
Opening the web interface after a few idle minutes took about 20 seconds.

The crate has a replay check for this, but never stores the timestamp it
compares with, and lets an equal one through. The patch, in
`Handshake::respond` (`src/handshake.rs`), does both, and `src/endpoint.rs` has
a test for it. `crates/features/remote_access/tests/tailscale_tunnel.rs` runs
the same check on the crate the server is built with.

## Bumping

When the `tailscale` crates are bumped, remove this directory, its
`[patch.crates-io]` entry, the other mentions of `vendor/ts_tunnel`, and
`patchedCrate` and `keepPatchedCrate` under `nix/`. If `tailscale_tunnel.rs`
then fails, the release still has the bug: copy the new
version here and apply the patch again.

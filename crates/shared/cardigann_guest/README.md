# Cardigann guest

Prowlarr's C# Cardigann engine compiled to a wasip2 component, which Mydia runs
with wasmtime (`crates/shared/cardigann_engine`). Design notes and the spike
results are in `SPIKE.md`; the engine substitutions are in `SUBSTITUTIONS.md`.

## Building

Everything runs in Docker, so no .NET or Rust toolchain is needed on the host.

    crates/shared/cardigann_guest/build.sh test   # xunit tests on plain .NET
    crates/shared/cardigann_guest/build.sh wasm   # out/cardigann.wasm

A cold `wasm` build takes several minutes. Caches live in
`~/.cache/mydia-cardigann-nuget`, `~/.cache/mydia-cardigann-nuget-wasi-sdk` and
`~/.cache/mydia-cardigann-cargo`. Only `out/cardigann.wasm` (composed, with
`wasi:http` and `wasi:sockets` removed, debug sections stripped, 39 MB) gets
compiled; `out/cardigann-raw.wasm` is an intermediate.

## The published files

Nobody builds the guest to run Mydia, and the server never compiles it:
compiling takes tens of seconds and over a gigabyte of memory. CI compiles it for
every platform the server runs on and publishes the results as a release, and
`ARTIFACT.toml` in this directory pins the release this checkout uses.

The release tag is `cardigann-cwasm-<guest>-wasmtime<version>-cfg<n>`. It holds
`cardigann-<guest>-wasmtime<version>-cfg<n>-<platform>.cwasm.gz` for
`linux-x86_64`, `linux-aarch64`, `macos-aarch64` and `windows-x86_64` (about
27 MB each, 110 to 130 MB unpacked), plus `ARTIFACT.toml`, `LICENSE` and
`NOTICE`.

- `<guest>` is the source hash that `scripts/source-hash.sh` prints: the first 16
  hex characters of a SHA-256 over every tracked file in this directory, as
  `path NUL contents` in byte-sorted path order. Build output, docs (`*.md`) and
  `ARTIFACT.toml` are left out.
- `<version>` is the wasmtime version in the root `Cargo.lock`. A compiled file
  loads only into exactly that version.
- `<n>` is `CONFIG_VERSION` in `crates/shared/cardigann_engine/src/config.rs`.
  Bump it with any change to the engine configuration, or to wasmtime's Cargo
  features, that makes existing files stop loading.

## Publishing a new version

A change to the guest, to the locked wasmtime version or to `CONFIG_VERSION`
needs a new release and a new pin, in the same pull request. From the branch,
once everything but the pin is committed:

    git push origin HEAD:<branch>
    gh workflow run cardigann-guest.yml --ref <branch> -f publish=true
    # when the run is done, with the tag its summary shows:
    gh release download <tag> --pattern ARTIFACT.toml \
      --dir crates/shared/cardigann_guest --clobber
    git add crates/shared/cardigann_guest/ARTIFACT.toml

Then commit it. `ARTIFACT.toml` is not part of the source hash, so committing it
does not outdate itself.

`.github/workflows/cardigann-guest.yml` builds the guest, compiles it for all four
platforms on one Linux runner, runs the engine tests with the result on a runner
of each platform, and only then publishes. Without `-f publish=true` it stops
before publishing. Pull requests get that too, without the test on macOS, whose
runners are scarce.

- Take the pin from the release, never from your own build or from the run's
  artifacts. Releases are immutable, so a second run for the same version
  publishes nothing, and its files need not be the same bytes.
- `the_pin_matches_this_workspace` (in `crates/shared/cardigann_engine`) fails
  while the pin is missing or names another wasmtime version or `CONFIG_VERSION`.
  A Dependabot pull request that moves wasmtime therefore stays red until someone
  publishes from its branch and commits the pin.
- A guest change without a new pin only puts a warning in the workflow's summary:
  the pinned engine still works, it just lacks the change.

## Running the Rust tests

    crates/shared/cardigann_guest/scripts/fetch-cwasm.sh
    cargo nextest run -p mydia-cardigann-engine

The script downloads the pinned file for this machine into `target/cardigann`,
checks it against the pin and does nothing when it is already there. Without the
file, tests that need the guest print a reason and pass; CI runs the script and
sets `MYDIA_REQUIRE_CARDIGANN=1`, which makes them fail instead.
`MYDIA_CARDIGANN_CWASM=<path>` points them at another file, such as a local build:

    cargo run -p mydia-cardigann-engine --features precompile --bin precompile -- \
      --wasm crates/shared/cardigann_guest/out/cardigann.wasm \
      --guest-hash "$(crates/shared/cardigann_guest/scripts/source-hash.sh)" \
      --out <dir>
    gunzip <dir>/*-linux-x86_64.cwasm.gz

## Host-side behaviour that is not Prowlarr's

The guest behaves as Prowlarr does; what Mydia adds is in
`crates/features/indexers/src/cardigann/prowlarr/adapter.rs`:

- **Mirror failover.** Prowlarr has none. A search that comes back empty with the
  guest's `request-failed` flag is repeated against the next entry of `links:`
  (the stored `active_link` first, three at most), and a mirror that answers after
  another failed is stored as `active_link`, as with the built-in engine. Login,
  download and the connection test go to `active_link` too. The attempts share the
  search deadline, and no mirror is started with under two seconds left.
- **Failed searches are errors.** Where every mirror ended empty with the flag, the
  adapter returns the error the built-in engine returns for HTTP failures
  (`search_failed`, "Server error: HTTP 503" or "HTTP 403", with
  `details.tracker_status`; `connection_failed` when no response came back), so the
  UI and health tracking treat both engines alike. The guest itself returns the
  empty page.

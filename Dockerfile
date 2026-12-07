# syntax=docker/dockerfile:1.4

# ============================================
# Flutter Build Stage
# ============================================
# The Flutter version comes from player/.fvmrc, the single source of truth shared
# with devenv.nix, player/flake.nix and the CI workflows. Nothing to sync here.
#
# This installs the SDK rather than using a cirruslabs/flutter image because
# cirruslabs lags patch releases, so no tag of theirs can be relied on to match
# .fvmrc. Installing also skips the Android SDK and JDK that image bundles and
# this web build never touches.
#
# Do not reintroduce a version number in this comment. ci-nix.yml's "Check /
# Flutter Pin" job scans every build and CI file for a Flutter version literal
# and fails on any hit, so the version is always read from .fvmrc at build time.
FROM debian:bookworm-slim AS flutter-builder

# curl and unzip are Flutter's own dependencies, not ours: bin/internal/
# update_dart_sdk.sh curls the Dart SDK zip, and the tool shells out to unzip for
# the Dart SDK and the engine artifacts precache pulls.
RUN apt-get update && apt-get install -y --no-install-recommends \
      ca-certificates \
      curl \
      git \
      jq \
      unzip \
    && rm -rf /var/lib/apt/lists/*

# Layer keyed on .fvmrc alone, so the SDK is re-fetched only when the pin moves.
#
# The SDK comes from the tagged git checkout rather than the published
# flutter_linux_*.tar.xz archive because Flutter publishes those for x64 Linux
# only, while release.yml builds this image natively on arm64 runners too. A git
# checkout carries no prebuilt Dart SDK, so update_dart_sdk.sh fetches the one
# matching whichever architecture is building.
#
# safe.directory is required because that checkout is owned by root while Flutter
# shells out to git against it. precache --web warms the web artifacts inside
# this cached layer so `flutter build web` does not fetch them on every build.
COPY player/.fvmrc /tmp/.fvmrc
RUN FLUTTER_VERSION="$(jq -r .flutter /tmp/.fvmrc)" && \
    git clone --depth 1 --branch "$FLUTTER_VERSION" \
      https://github.com/flutter/flutter.git /opt/flutter && \
    git config --global --add safe.directory /opt/flutter && \
    /opt/flutter/bin/flutter config --no-analytics && \
    /opt/flutter/bin/flutter precache --web

ENV PATH="/opt/flutter/bin:${PATH}"

WORKDIR /app/player

# Copy player source
COPY player/pubspec.yaml player/pubspec.lock ./
COPY player/build.yaml ./
# gen_l10n reads this during `flutter pub get` to generate lib/l10n/gen/.
# Without it the web build fails on the missing AppLocalizations.
COPY player/l10n.yaml ./
COPY player/lib ./lib
COPY player/web ./web
COPY player/rust_builder ./rust_builder
# Path dependencies pubspec.yaml declares (the macOS video-hdr libmpv). The web
# build never compiles them, but `pub get` cannot resolve without them.
COPY player/packages ./packages
# Everything `pubspec.yaml` declares under `flutter: assets:`/`fonts:`/`shaders:`
# — the bundled Inter faces, their license and the fragment shaders.
# `flutter build web` hard-fails ("No file or variants found for asset") if a
# declared asset is missing from the build context, so this must track the
# pubspec.
COPY player/assets ./assets
COPY player/shaders ./shaders

# Copy the GraphQL schema (resolves symlink from priv/graphql/)
COPY priv/graphql/schema.graphql ./lib/graphql/schema.graphql

# Install dependencies, generate code, and build
# Cache pub packages to avoid re-downloading 1656 dependencies each build
# --pwa-strategy=none: a scope holds exactly one service worker registration,
# and web/sw.js needs the app's own scope to intercept media requests over p2p.
# Leaving Flutter's worker on would mean the two replacing each other on every
# load and playback cycle. Flutter's own build prints that its service worker
# is deprecated and slated for removal.
RUN --mount=type=cache,target=/root/.pub-cache,sharing=locked \
    flutter pub get --enforce-lockfile && \
    dart run build_runner build && \
    flutter build web --release --base-href /player/ --tree-shake-icons --pwa-strategy=none

# ============================================
# Elixir Build Stage
# ============================================
# hexpm/elixir rather than the official elixir image, because its tags name
# the exact Elixir, OTP and Alpine versions (<elixir>-erlang-<otp>-alpine-
# <alpine>), and the official image's tags cannot say which Alpine a builder
# runs on. That matters twice here:
#
# - The release this stage builds carries this stage's ERTS into the runtime
#   stage (mix.exs declares no `releases`, so include_erts defaults to true).
#   That ERTS links against this Alpine's libcrypto, ncurses and libstdc++, so
#   the Alpine minor here must equal the runtime stage's `FROM alpine:` minor.
# - musl 1.2.6 (Alpine 3.24 and later) rejects any sigaltstack() size below
#   sysconf(_SC_MINSIGSTKSZ). On a CPU with a large XSAVE area (AVX-512, AMX)
#   that exceeds the fixed size older ERTS asked for, and the VM aborted at
#   startup with "sys_sigaltstack(): Failed to set alternate signal stack".
#   OTP fixed its side in erlang/otp#11376, first released in OTP 29.1. On a
#   musl 1.2.6 base, never pin an OTP patch older than that.
#
# Digest-pinned too: nothing bumps it automatically (.github/dependabot.yml has
# no docker ecosystem). ci-nix.yml's "Check / BEAM Pin" job asserts the tag's
# Elixir minor, OTP major and Alpine minor against .elixir-version,
# .otp-version and the runtime stage.
FROM hexpm/elixir:1.20.4-erlang-29.1-alpine-3.24.2@sha256:b6fda8246507074bd84911c234bfc9b346c391b2be7f9fd275e37d9bc5a049b6 AS toolchain

# The official elixir image sets this and hexpm/elixir does not. Without it the
# VM falls back to latin1 native filename encoding.
ENV LANG=C.UTF-8

# Install build dependencies
#
# cmake is for lazy_html's source fallback. Its precompiled NIF comes from a
# GitHub release through :httpc, which rejects GitHub's redirect once its
# headers pass 10 KB ({:header_too_long, {:max, 10240}}), and they did in
# October 2026. Tailwind has the same problem; see mix mydia.tailwind_install.
RUN apk add --no-cache \
    build-base \
    cmake \
    git \
    nodejs \
    npm \
    sqlite-dev \
    postgresql16-dev \
    curl \
    ca-certificates

# Rust via rustup (not apk) so the wasm32 target is available for the bundled
# plugin guests built by the :plugins mix compiler — apk's rust cannot
# `rustup target add`. The same host toolchain still builds the p2p NIF.
# Keep the default CARGO_HOME (/root/.cargo) so the existing registry/git cache
# mounts on the compile steps below still apply.
#
# The version is NOT named here. rust-toolchain.toml is copied in first and
# `rustup toolchain install` (no argument) reads both the channel and the
# wasm32-wasip2 target from it, which is also where the wasi-0.2.6 / wasmex
# constraint is documented. CI fails the build if this file names a Rust
# version again.
WORKDIR /app
COPY rust-toolchain.toml ./
ENV PATH="/root/.cargo/bin:${PATH}"
RUN curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs \
    | sh -s -- -y --default-toolchain none --profile minimal --no-modify-path && \
    rustup toolchain install

# Increase hex timeout for slow networks/CI
ENV HEX_HTTP_TIMEOUT=300000

# Install Hex and Rebar
RUN mix local.hex --force && mix local.rebar --force

# ── nifs: the Rustler crates, built apart from lib/ ──────────────────────────
# `mix compile` used to build these in `builder`, after `COPY lib`, so any
# Elixir change rebuilt iroh from scratch (5m20s of the player E2E image build
# on 2026-10-30). Built here from the crates alone, the layer stays cached in
# the registry until native/ or the toolchain changes. Each crate's
# .cargo/config.toml turns crt-static off on musl, the one flag Rustler's own
# build would have needed, so cargo runs from the crate directory. The output
# names match what Rustler copies to priv/native/ (no lib prefix).
#
# The target dirs are cache mounts, so only the two .so files in /out persist
# in the layer. Left in the layer, target/ is about a GB that the mode=max
# registry cache would push on every native/ change and pull on every cache
# hit. The mounts also make local rebuilds after a native/ change incremental;
# CI runners start them cold, and the registry layer cache still covers
# unchanged crates.
FROM toolchain AS nifs
COPY native/mydia_p2p_core ./native/mydia_p2p_core
COPY native/mydia_p2p ./native/mydia_p2p
COPY native/mydia_subsync ./native/mydia_subsync
RUN --mount=type=cache,target=/root/.cargo/registry,sharing=locked \
    --mount=type=cache,target=/root/.cargo/git,sharing=locked \
    --mount=type=cache,target=/app/native/mydia_p2p/target,sharing=locked \
    --mount=type=cache,target=/app/native/mydia_subsync/target,sharing=locked \
    set -eu; mkdir -p /out; \
    for crate in mydia_p2p mydia_subsync; do \
      (cd "native/$crate" && cargo build --release --locked); \
      cp "native/$crate/target/release/lib$crate.so" "/out/$crate.so"; \
    done

# ── plugins: bundled WASM guests, built apart from lib/ ─────────────────────
# Mirrors `nifs` above: `mix compile` used to build every `plugins/*/` guest
# after `COPY lib`, so any Elixir change rebuilt all bundled crates from scratch
# (~133s on every backend change's server image build). Built here from
# the SDK and `plugins/` alone, the layer stays cached in the registry until
# `plugins/`, `native/mydia_plugin_sdk/`, `native/mydia_plugin_macros/`, or the
# toolchain changes. Target dirs stay in BuildKit cache mounts so only the
# compact `.wasm` outputs land in `/out`.
FROM toolchain AS plugins
COPY native/mydia_plugin_sdk ./native/mydia_plugin_sdk
COPY native/mydia_plugin_macros ./native/mydia_plugin_macros
COPY plugins ./plugins
RUN --mount=type=cache,target=/root/.cargo/registry,sharing=locked \
    --mount=type=cache,target=/root/.cargo/git,sharing=locked \
    --mount=type=cache,target=/app/plugins/plex/target,sharing=locked \
    --mount=type=cache,target=/app/plugins/simkl_sync/target,sharing=locked \
    --mount=type=cache,target=/app/plugins/webhook_notifier/target,sharing=locked \
    set -eu; mkdir -p /out; \
    for manifest in plugins/*/Cargo.toml; do \
      dir="$(dirname "$manifest")"; \
      name="$(basename "$dir")"; \
      (cd "$dir" && cargo build --release --target wasm32-wasip2); \
      cp "$dir/target/wasm32-wasip2/release/$name.wasm" "/out/$name.wasm"; \
    done

# ── rqbit: the built-in torrent engine ───────────────────────────────────────
FROM toolchain AS rqbit
ARG RQBIT_VERSION=9.0.1
# rqbit links libssl and libcrypto, and the musl target links statically, so the
# link fails with "cannot find -lssl" without the static archives.
RUN apk add --no-cache openssl-dev openssl-libs-static
RUN --mount=type=cache,target=/root/.cargo/registry,sharing=locked \
    --mount=type=cache,target=/root/.cargo/git,sharing=locked \
    cargo install rqbit --version "${RQBIT_VERSION}" --locked --root /out

# ── vpn-exec: runs rqbit and curl inside the vpn netns ───────────────────────
# Also vpn-netns-hold, the process that keeps that netns alive without a mount.
FROM alpine:3.24 AS vpn-exec
RUN apk add --no-cache gcc musl-dev linux-headers
COPY docker/vpn-exec.c docker/vpn-netns-hold.c /src/
RUN mkdir -p /out && \
    gcc -static -O2 -Wall -Werror -o /out/vpn-exec /src/vpn-exec.c && \
    gcc -static -O2 -Wall -Werror -o /out/vpn-netns-hold /src/vpn-netns-hold.c

# ── gluetun: upstream, pinned by vendor/gluetun/VERSION ──────────────────────
# With vendor/gluetun/patches/ applied: one so gluetun can be told not to
# write the container's /etc/resolv.conf, and an upstream fix for public IP
# lookups that stop once ipinfo is rate-limited (vendor/gluetun/README.md).
FROM golang:1.26-alpine AS gluetun
RUN apk add --no-cache git
COPY vendor/gluetun /vendor-gluetun
RUN set -eu; \
    git -c advice.detachedHead=false clone --depth 1 --branch "$(cat /vendor-gluetun/VERSION)" \
      https://github.com/qdm12/gluetun.git /src; \
    cd /src; \
    git -c user.name=build -c user.email=build@localhost am /vendor-gluetun/patches/*.patch; \
    CGO_ENABLED=0 go build -trimpath -ldflags="-s -w" -o /out/gluetun ./cmd/gluetun

# ── passt: pasta for the VPN netns, pinned by vendor/passt/VERSION ───────────
# Built from source with vendor/passt/patches/ so pasta runs under Docker's
# default seccomp profile, which denies the pivot_root() in its self-sandbox
# (vendor/passt/README.md). Replaces Alpine's passt package, same version.
FROM alpine:3.24 AS passt
# seccomp.sh, which generates the seccomp filter, needs fmt (coreutils).
RUN apk add --no-cache gcc make musl-dev linux-headers git coreutils
COPY vendor/passt /vendor-passt
RUN set -eu; \
    git -c advice.detachedHead=false clone --depth 1 --branch "$(cat /vendor-passt/VERSION)" \
      https://passt.top/passt /src; \
    cd /src; \
    version="$(cat /vendor-passt/VERSION)"; \
    commit="$(git rev-parse --short=7 HEAD)"; \
    if [ "$commit" != "${version##*.}" ]; then \
      echo "passt tag $version is at $commit, not ${version##*.}" >&2; exit 1; \
    fi; \
    git -c user.name=build -c user.email=build@localhost am /vendor-passt/patches/*.patch; \
    make passt pasta $(if [ "$(uname -m)" = x86_64 ]; then echo passt.avx2 pasta.avx2; fi); \
    mkdir -p /out; \
    for f in passt passt.avx2 pasta pasta.avx2; do \
      if [ -e "$f" ]; then cp -P "$f" /out/; fi; \
    done

# ── deps: Hex dependencies on top of the toolchain ───────────────────────────
FROM toolchain AS deps

# Database type: sqlite (default) or postgres
# This is a BUILD-TIME argument that determines which database adapter is compiled into the release
# It CANNOT be changed at runtime - each Docker image is built for a specific database
ARG DATABASE_TYPE=sqlite

# BUILD_COMMIT is deliberately not declared here. Its value changes on every
# commit, so setting it at this height makes every RUN below uncacheable. It
# lives beside BUILD_VERSION just above `mix compile`; the full explanation is
# in the comment there, and ci.yml fails the build if it moves back up.

# Set build environment
ENV MIX_ENV=prod
ENV DATABASE_TYPE=${DATABASE_TYPE}

# Create app directory
WORKDIR /app

# Copy dependency manifests
COPY mix.exs mix.lock ./

# Install dependencies
# Cache hex packages to avoid re-downloading each build
RUN --mount=type=cache,target=/root/.hex,sharing=locked \
    mix deps.get --only prod

# Apply patches to dependencies
# Fix ueberauth_oidcc to respect user-provided response_mode option
# This prevents auto-selection of JARM modes (query.jwt) which some OIDC providers
# advertise but don't properly support
COPY patches/ueberauth_oidcc_request.ex ./deps/ueberauth_oidcc/lib/ueberauth_oidcc/request.ex

# Patch Wasmex to add a portable ISA baseline (EngineConfig.isa_baseline), which
# the `cwasm` stage below compiles the published Cardigann .cwasm with so it
# loads on any CPU of its architecture. The patch lives in the Rust half of the
# NIF, so Wasmex is built from source below instead of downloading its
# precompiled NIF.
# `mix deps.patch` is the step every `mix deps.get` runs in dev and CI. It
# skipped in the deps.get layer above, which has no patches/ yet.
COPY patches/wasmex ./patches/wasmex
RUN mix deps.patch

# Compile dependencies
# Cache cargo registry for Rust NIF compilation (wasmex).
# WASMEX_BUILD=1 makes rustler_precompiled build the patched NIF from source.
# Set as ENV, not a prefix on the command: ci.yml anchors on a bare
# `mix deps.compile` line.
ENV WASMEX_BUILD=1
RUN --mount=type=cache,target=/root/.cargo/registry,sharing=locked \
    --mount=type=cache,target=/root/.cargo/git,sharing=locked \
    --mount=type=cache,target=/app/deps/wasmex/native/wasmex/target,sharing=locked \
    mix deps.compile

# Prove the Wasmex patch took effect: Wasmex's precompiled download ignores
# isa_baseline and compiles for the host's CPU features, so the two engines
# would write the same (deterministic) artifact.
RUN elixir -pa "_build/prod/lib/*/ebin" -e ' \
      {:ok, wasm} = Wasmex.Wat.to_wasm("(module (func (export \"f\")))"); \
      precompile = fn config -> \
        {:ok, engine} = Wasmex.Engine.new(config); \
        {:ok, artifact} = Wasmex.Engine.precompile_module(engine, wasm); \
        artifact \
      end; \
      true = precompile.(%Wasmex.EngineConfig{}) != precompile.(%Wasmex.EngineConfig{isa_baseline: true}); \
      IO.puts("wasmex NIF is patched")'

# ── builder: the application on top of deps (cwasm below also reuses deps) ───
FROM deps AS builder

# Copy application source
COPY config ./config
COPY priv ./priv
COPY lib ./lib
COPY assets ./assets
COPY native ./native
# Prebuilt in the `nifs` and `plugins` stages. MYDIA_PREBUILT_NIFS and
# MYDIA_PREBUILT_PLUGINS skip cargo during `mix compile`, so `mix compile` loads
# the prebuilt .so and .wasm artifacts without rebuilding Rust crates on every
# Elixir change. Keep `mix compile` on its own line (the ci.yml guard matches it).
COPY --from=nifs /out/mydia_p2p.so /out/mydia_subsync.so ./priv/native/
ENV MYDIA_PREBUILT_NIFS=1
COPY --from=plugins /out/*.wasm ./priv/plugins/
ENV MYDIA_PREBUILT_PLUGINS=1

# Copy Flutter build output from flutter-builder stage
COPY --from=flutter-builder /app/player/build/web ./priv/static/player

# Build identity. BUILD_VERSION is set by CI from the git tag and defaults to
# "dev" for local builds. BUILD_COMMIT is the SHA, set for master and release
# builds so the version renders as "X.Y.Z*<short-commit>".
#
# Both are read at compile time: mix.exs reads BUILD_VERSION for the project
# version, and Mydia.System captures BUILD_COMMIT into a module attribute. Both
# also change per build, so this position, below the dependency layers and above
# `mix compile`, is load-bearing in both directions.
#
# Higher is wrong. BuildKit folds a RUN's environment into its ExecOp cache key,
# while a COPY is a FileOp that ignores it, so a commit-varying ENV above
# `mix deps.get` and `mix deps.compile` leaves those two permanently uncacheable
# in both ci-docker.yml and release.yml. That asymmetry is
# what hid the bug for so long: the build log showed `COPY mix.exs mix.lock` as
# CACHED with every RUN beneath it missing, which reads as impossible. Here it
# costs nothing, because the source COPYs above already vary per commit.
#
# Lower is also wrong. `mix release` recompiles nothing, so setting BUILD_COMMIT
# after `mix compile` leaves Mydia.System's attribute nil and drops the commit
# suffix from the version and from crash reports, with no build or test failure
# to catch it. ci.yml guards this placement.
ARG BUILD_VERSION=""
ENV BUILD_VERSION=${BUILD_VERSION}
ARG BUILD_COMMIT=""
ENV BUILD_COMMIT=${BUILD_COMMIT}

# Compile the application. The Rustler NIFs come from `nifs` and the bundled
# plugin guests come from `plugins`; cargo no longer runs here. Keep `mix
# compile` on its own line for the ci.yml build-identity guard.
RUN \
    mix compile

# Prove the prebuilt NIFs load. Rustler's on_load fails the module load when
# the .so is missing or built for the wrong libc, which would otherwise surface
# only at boot as "module Mydia.P2p is not available".
RUN elixir -pa "_build/prod/lib/*/ebin" -e ' \
      for m <- [Mydia.P2p, Mydia.Subsync], do: {:module, ^m} = Code.ensure_loaded(m); \
      IO.puts("prebuilt NIFs load")'

# The Cardigann wasm guest is NOT in the image. Installs that opt in with
# Prowlarr's engine (CARDIGANN_ENGINE=prowlarr, or the Indexers page) download it into their data directory on first boot,
# verified against a SHA-256 pinned at build time: either
# native/cardigann_guest/ARTIFACT_SHA256, or the release's `.sha256` sidecar,
# fetched here (only the 64-character sidecar, never the guest) into
# priv/cardigann/. The :cardigann_guest compiler does not fetch in a
# prod build.
#
# The guest is published after a master push, so a build of a commit that
# changes it can have no sidecar yet. That is soft by default (the engine then
# reports "no published Cardigann engine for this build") and fatal for release
# images, which pass CARDIGANN_REQUIRE_PIN=true.
ARG CARDIGANN_REQUIRE_PIN=false
RUN if [ "$CARDIGANN_REQUIRE_PIN" = "true" ]; then \
      mix mydia.cardigann_guest pin --require; \
    else \
      mix mydia.cardigann_guest pin; \
    fi

# The precompiled guest for this image's architecture (buildx runs this stage
# once per platform). Soft for every image: without it an install compiles the
# guest on first boot, as before. Only the 64-character sidecar is fetched.
RUN mix mydia.cardigann_guest pin --cwasm

# Fail the build if a bundled plugin's wasm artifact was not produced (the
# :plugins compiler graceful-skips a missing toolchain, so this is the guard
# that a release image never ships without its bundled plugins).
RUN for m in priv/plugins/*.json; do \
      [ -e "$m" ] || continue; \
      w="priv/plugins/$(basename "$m" .json).wasm"; \
      test -f "$w" || { echo "ERROR: missing built plugin artifact $w" >&2; exit 1; }; \
    done

# Build Phoenix assets
# Cache npm packages to avoid re-downloading each build
RUN --mount=type=cache,target=/root/.npm,sharing=locked \
    cd assets && \
    npm ci --prefix . --progress=false --no-audit --loglevel=error && \
    cd .. && \
    mix assets.deploy

# Build release
RUN mix release

# Precompiles the Cardigann guest for this platform, for
# .github/workflows/cardigann-cwasm.yml. Built only with --target cwasm-out and a
# `guest` build context holding cardigann.wasm; never part of the image.
FROM deps AS cwasm
ARG CWASM_ASSET
COPY lib/mydia/indexers/cardigann/wasm/engine_config.ex lib/mydia/indexers/cardigann/wasm/engine_config.ex
COPY scripts/cardigann_precompile.exs ./scripts/cardigann_precompile.exs
RUN --mount=from=guest,target=/guest \
    test -n "$CWASM_ASSET" && \
    elixir -pa "_build/prod/lib/*/ebin" scripts/cardigann_precompile.exs /guest/cardigann.wasm /out "$CWASM_ASSET"

FROM scratch AS cwasm-out
COPY --from=cwasm /out/ /

# ── vpn-netns-test: the VPN pieces alone, for the netns e2e (no Elixir release) ─
# Same Alpine as the runtime stage. Built with
# `docker build --target vpn-netns-test`; it is never the default target.
FROM alpine:3.24 AS vpn-netns-test
RUN apk add --no-cache nftables iproute2 curl su-exec libcap libcap-setcap \
    openvpn iptables ip6tables ca-certificates && \
    addgroup -g 1000 mydia && \
    adduser -D -u 1000 -G mydia mydia
COPY --from=gluetun /out/gluetun /usr/local/bin/gluetun
COPY --from=passt /out/ /usr/local/bin/
# As in the runtime stage: gluetun execs OpenVPN as openvpn2.6.
RUN ln -s /usr/sbin/openvpn /usr/local/bin/openvpn2.6
COPY --from=vpn-exec /out/vpn-exec /usr/local/bin/vpn-exec
RUN chown root:mydia /usr/local/bin/vpn-exec && \
    chmod 0750 /usr/local/bin/vpn-exec && \
    setcap cap_sys_admin+ep /usr/local/bin/vpn-exec
COPY --from=vpn-exec /out/vpn-netns-hold /usr/local/bin/vpn-netns-hold
RUN chmod 0700 /usr/local/bin/vpn-netns-hold
COPY docker/vpn-gluetun-post-rules.txt /iptables/post-rules.txt
COPY docker/vpn-preflight.sh /usr/local/bin/vpn-preflight
COPY docker/vpn-netns-e2e.sh /usr/local/bin/vpn-netns-e2e
RUN chmod 755 /usr/local/bin/vpn-preflight /usr/local/bin/vpn-netns-e2e

# ============================================
# Runtime Stage
# ============================================
# Bare Alpine, not an erlang image. mix.exs declares no `releases`, so
# include_erts defaults to true and the release carries the ERTS the builder
# produced; an image's own OTP would never run. The shared libraries that ERTS
# and the Rust NIFs link against are installed explicitly below.
#
# The Alpine minor must equal the builder tag's, because that bundled ERTS
# links against the builder's libcrypto, ncurses and libstdc++. The tag floats
# within the minor so security patches still arrive. See the builder stage for
# why a musl 1.2.6 base needs OTP 29.1 or later.
FROM alpine:3.24

# Database type: sqlite (default) or postgres
# This argument is only used for image labels - the actual adapter is already compiled
ARG DATABASE_TYPE=sqlite

# Add OCI labels following LinuxServer.io standards
LABEL org.opencontainers.image.title="Mydia" \
      org.opencontainers.image.description="Modern, self-hosted media management platform" \
      org.opencontainers.image.url="https://github.com/getmydia/mydia" \
      org.opencontainers.image.source="https://github.com/getmydia/mydia" \
      org.opencontainers.image.vendor="Mydia" \
      org.opencontainers.image.licenses="AGPL-3.0-or-later" \
      org.opencontainers.image.database="${DATABASE_TYPE}" \
      maintainer="Mydia"

# Install runtime dependencies including LSIO-compatible tools
# libpq is needed for PostgreSQL connections at runtime
# sqlite provides the sqlite3 CLI for database inspection
# openssl is needed for self-signed certificate generation
# libstdc++ and ncurses-libs came from the erlang base this image used to use;
# the bundled ERTS and the Rust NIFs link against them
# VA and Vulkan drivers for hardware transcoding and libplacebo tonemapping.
# ffmpeg links libva unconditionally and advertises `vaapi` in -hwaccels
# whether or not a driver exists, so without these the feature detects as
# present and then fails at vaInitialize. Similarly, ffmpeg compiles in
# libplacebo, which needs a Vulkan ICD at runtime (Intel ANV, AMD RADV, or
# Mesa lavapipe software fallback) to tonemap Dolby Vision Profile 5 without
# failing with VK_ERROR_INCOMPATIBLE_DRIVER.
# mesa-va-gallium covers AMD and older Intel; intel-media-driver covers
# Broadwell and newer; libva-utils provides vainfo, which the probe parses.
# Adds roughly 250MB uncompressed (measured: 154MB -> 407MB on this package
# set), most of it llvm21-libs (~170MB), pulled in transitively by
# mesa-va-gallium because its gallium driver compiles shaders through LLVM;
# intel-media-driver itself is only ~38MB. The compressed layer delta will
# be smaller, but on that order.
# Alpine builds intel-media-driver for x86_64 only, and apk fails the whole
# install on a missing package, so it is added on amd64 alone. PR CI builds
# only amd64; the arm64 image is first built by release.yml.
ARG TARGETARCH
RUN apk add --no-cache \
    sqlite \
    libpq \
    curl \
    ca-certificates \
    ffmpeg \
    chromaprint \
    fdk-aac \
    mesa-va-gallium \
    mesa-vulkan-intel \
    mesa-vulkan-ati \
    mesa-vulkan-swrast \
    libva-utils \
    su-exec \
    tzdata \
    shadow \
    openssl \
    libstdc++ \
    ncurses-libs \
    openvpn \
    iptables \
    ip6tables \
    iproute2 \
    nftables \
    libcap \
    libcap-setcap && \
    if [ "$TARGETARCH" = "amd64" ]; then apk add --no-cache intel-media-driver; fi

# Create app user with default UID/GID (will be updated by entrypoint if needed)
RUN addgroup -g 1000 mydia && \
    adduser -D -u 1000 -G mydia mydia

COPY --from=rqbit /out/bin/rqbit /usr/local/bin/rqbit
COPY --from=gluetun /out/gluetun /usr/local/bin/gluetun
# pasta links the VPN netns to the container's (the passt stage).
COPY --from=passt /out/ /usr/local/bin/
# gluetun execs OpenVPN as openvpn2.6 (or openvpn2.5), names upstream's image
# provides and Alpine's package does not.
RUN ln -s /usr/sbin/openvpn /usr/local/bin/openvpn2.6
# vpn-exec enters the vpn netns for rqbit and curl. Only group mydia may run it,
# and its file capability is the only privilege the BEAM's children ever get.
COPY --from=vpn-exec /out/vpn-exec /usr/local/bin/vpn-exec
RUN chown root:mydia /usr/local/bin/vpn-exec && \
    chmod 0750 /usr/local/bin/vpn-exec && \
    setcap cap_sys_admin+ep /usr/local/bin/vpn-exec
# vpn-netns-hold creates and holds the vpn netns; only the root loop runs it.
COPY --from=vpn-exec /out/vpn-netns-hold /usr/local/bin/vpn-netns-hold
RUN chmod 0700 /usr/local/bin/vpn-netns-hold
# gluetun's firewall lets the namespace's DNS redirect through (the file says why).
COPY docker/vpn-gluetun-post-rules.txt /iptables/post-rules.txt
COPY docker/vpn-preflight.sh /usr/local/bin/vpn-preflight
RUN chmod 755 /usr/local/bin/vpn-preflight

# Create necessary directories with proper permissions
RUN mkdir -p /app /config /data /media && \
    chown -R mydia:mydia /app /config /data /media

# Set working directory
WORKDIR /app

# Copy release from builder
COPY --from=builder --chown=mydia:mydia /app/_build/prod/rel/mydia ./

# Copy entrypoint script
COPY docker-entrypoint-prod.sh /docker-entrypoint.sh
RUN chmod +x /docker-entrypoint.sh

# Copy CLI wrapper script
COPY scripts/mydia-cli.sh /usr/local/bin/mydia-cli
RUN chmod +x /usr/local/bin/mydia-cli

# Set environment variables
# Note: DATABASE_TYPE is NOT set here - it's a build-time argument only
# The database adapter is compiled into the release and cannot be changed at runtime
ENV HOME=/app \
    MIX_ENV=prod \
    PHX_SERVER=true \
    DATABASE_PATH=/config/mydia.db \
    P2P_KEYPAIR_PATH=/config/p2p_keypair.bin \
    PORT=4000 \
    PUID=1000 \
    PGID=1000 \
    TZ=UTC

# Expose HTTP and HTTPS ports
EXPOSE 4000 4443

# Declare volumes following LSIO conventions
VOLUME ["/config", "/data", "/media"]

# Health check
HEALTHCHECK --interval=30s --timeout=3s --start-period=40s --retries=3 \
    CMD curl -f http://localhost:4000/health || exit 1

# Set entrypoint and default command
ENTRYPOINT ["/docker-entrypoint.sh"]
CMD ["/app/bin/mydia", "start"]

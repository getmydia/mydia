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
# Do not reintroduce a version number in this comment. The `Repo
# checks` job of ci.yml scans every build and CI file for a Flutter version literal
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
# only, while ci-docker.yml and release.yml build this image natively on arm64
# runners too. A git checkout carries no prebuilt Dart SDK, so
# update_dart_sdk.sh fetches the one matching whichever architecture is building.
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
# Everything `pubspec.yaml` declares under `flutter: assets:`/`fonts:`: the
# bundled Inter faces and their license. The Liquid Glass shader ships inside
# the liquid_glass_lens package. `flutter build web` hard-fails ("No file or
# variants found for asset") if a declared asset is missing from the build
# context, so this must track the pubspec.
COPY player/assets ./assets

# Copy the GraphQL schema (resolves the symlink from parity/graphql/)
COPY parity/graphql/schema.graphql ./lib/graphql/schema.graphql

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
# Server Build Stages
# ============================================
# The admin SPA (web/), embedded into the server binary.
FROM node:24-alpine AS web
ARG PNPM_VERSION=12.9.0
WORKDIR /src
RUN npm install -g "pnpm@${PNPM_VERSION}"
COPY web/package.json web/pnpm-lock.yaml ./web/
RUN pnpm -C web install --frozen-lockfile
COPY web ./web
RUN pnpm -C web build

# Rust via rustup, on the runtime stage's Alpine. The version is NOT named
# here: `rustup toolchain install` (no argument) reads rust-toolchain.toml. CI
# fails the build if this file names a Rust version.
FROM alpine:3.24 AS rust-toolchain
RUN apk add --no-cache build-base cmake curl git ca-certificates perl
WORKDIR /src
COPY rust-toolchain.toml ./
ENV PATH="/root/.cargo/bin:${PATH}"
RUN curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs \
    | sh -s -- -y --default-toolchain none --profile minimal --no-modify-path && \
    rustup toolchain install

# The server's manifests alone, as a cargo-chef recipe: it stays byte for byte
# the same until a Cargo.toml, Cargo.lock or the toolchain changes.
FROM rust-toolchain AS server-recipe
ARG CARGO_CHEF_VERSION=0.1.78
RUN cargo install cargo-chef --version "${CARGO_CHEF_VERSION}" --locked
COPY Cargo.toml Cargo.lock ./
COPY crates ./crates
COPY parity ./parity
COPY bench/cardigann ./bench/cardigann
# Not `--bin mydia`: that prunes the recipe's Cargo.lock, and `cook --locked`
# then refuses it.
RUN cargo chef prepare --recipe-path /recipe.json

# The server: one static musl binary with both database backends, the SPA,
# the web player and the bundled plugin guests (crates/features/plugins/bundled)
# in it.
# server-deps compiles the third-party crates, in a layer the registry cache
# keeps across commits; most of the build is there.
FROM rust-toolchain AS server-deps
COPY --from=server-recipe /root/.cargo/bin/cargo-chef /root/.cargo/bin/cargo-chef
COPY --from=server-recipe /recipe.json /recipe.json
# A Cargo profile: `release` for releases, `next` for the `:master` image.
ARG SERVER_PROFILE=release
ENV SERVER_PROFILE=${SERVER_PROFILE}
RUN cargo chef cook --profile "$SERVER_PROFILE" --locked --recipe-path /recipe.json -p mydia-server --bin mydia

FROM server-deps AS server
COPY Cargo.toml Cargo.lock ./
COPY crates ./crates
COPY parity ./parity
COPY bench/cardigann ./bench/cardigann
COPY --from=web /src/web/dist ./web/dist
# The web player, embedded in the binary (crates/features/streaming/build.rs).
COPY --from=flutter-builder /app/player/build/web /player-web
ENV MYDIA_EMBED_PLAYER_DIR=/player-web

# Build identity, read at compile time (crates/kernel/http/src/router.rs).
# BUILD_VERSION is empty for branch builds; BUILD_COMMIT is the SHA. Both
# change per build and BuildKit folds them into every RUN's cache key below, so
# they must stay under the dependency layer. CI guards the placement.
ARG BUILD_VERSION=""
ENV BUILD_VERSION=${BUILD_VERSION}
ARG BUILD_COMMIT=""
ENV BUILD_COMMIT=${BUILD_COMMIT}
RUN cargo build --profile "$SERVER_PROFILE" --locked -p mydia-server --bin mydia && \
    install -D "target/$SERVER_PROFILE/mydia" /out/mydia && \
    rm -rf target

# ── rqbit: the built-in torrent engine ───────────────────────────────────────
FROM rust-toolchain AS rqbit
ARG RQBIT_VERSION=9.0.1
# rqbit links libssl and libcrypto, and the musl target links statically, so the
# link fails with "cannot find -lssl" without the static archives. Its build
# script builds rqbit's own web UI with npm.
RUN apk add --no-cache openssl-dev openssl-libs-static nodejs npm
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
# write the container's /etc/resolv.conf, an upstream fix for public IP
# lookups that stop once ipinfo is rate-limited, and one that asks PIA for a
# new forwarded port once it rejects the saved one (vendor/gluetun/README.md).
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

# ── vpn-netns-test: the VPN pieces alone, for the netns e2e (no server) ─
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
# Everything in the image but the server itself, which the last stage adds. The
# server binary is static; the packages below are the tools it runs. One image
# serves both databases: DATABASE_TYPE is read at runtime.
FROM alpine:3.24 AS runtime

# Add OCI labels following LinuxServer.io standards
LABEL org.opencontainers.image.title="Mydia" \
      org.opencontainers.image.description="Modern, self-hosted media management platform" \
      org.opencontainers.image.url="https://github.com/getmydia/mydia" \
      org.opencontainers.image.source="https://github.com/getmydia/mydia" \
      org.opencontainers.image.vendor="Mydia" \
      org.opencontainers.image.licenses="AGPL-3.0-or-later" \
      maintainer="Mydia"

# Install runtime dependencies including LSIO-compatible tools
# sqlite provides the sqlite3 CLI for database inspection
# openssl is needed for self-signed certificate generation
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
# only amd64; the arm64 image is first built by the push to master.
ARG TARGETARCH
RUN apk add --no-cache \
    sqlite \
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
# and its file capability is the only privilege the server's children ever get.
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

# Copy entrypoint script
COPY docker-entrypoint-prod.sh /docker-entrypoint.sh
RUN chmod +x /docker-entrypoint.sh

# Copy CLI wrapper script
COPY scripts/mydia-cli.sh /usr/local/bin/mydia-cli
RUN chmod +x /usr/local/bin/mydia-cli

# Everything the server writes goes to the volumes: MYDIA_DATA_DIR holds the
# certificates, provisioned tools and the CLI's admin channel.
ENV HOME=/app \
    MYDIA_DATA_DIR=/config \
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
CMD ["/app/bin/mydia", "serve"]

# ── What release.yml and release-server.yml export; the image uses neither ────
# The image's own server binary, for the Linux downloads. Exported after the
# image is built, so nothing compiles again.
FROM scratch AS release-files
COPY --from=server /out/mydia /mydia

# The web player, which the macOS and Windows binaries embed.
FROM scratch AS player-web
COPY --from=flutter-builder /app/player/build/web /

# ── layer-cache: everything that does not depend on the commit ───────────────
# ci-docker.yml builds this target first and exports the registry cache from
# it, so a server that fails to compile, or a canceled run, does not lose the
# dependency layers. One COPY per stage to keep; the image never uses it.
FROM scratch AS layer-cache
COPY --from=server-deps /recipe.json /server-deps
COPY --from=web /src/web/dist/index.html /web
COPY --from=flutter-builder /app/player/build/web/index.html /flutter-builder
COPY --from=vpn-netns-test /usr/local/bin/vpn-netns-e2e /vpn-netns-test
COPY --from=runtime /docker-entrypoint.sh /runtime

# ── The image ────────────────────────────────────────────────────────────────
# The server is the last layer: an update that changes nothing else downloads
# nothing else. Must stay the last stage, which is what a plain build makes.
FROM runtime
COPY --from=server /out/mydia /app/bin/mydia

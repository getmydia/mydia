{
  pkgs,
  lib,
  config,
  ...
}:

# The Mydia developer environment (devenv.sh). See AGENTS.md "Dev environment".
#
# `devenv shell` (or direnv, .envrc) gives the toolchain and this worktree's
# environment, and starts no server; `devenv up` starts them all: Postgres,
# `mydia serve` and Vite. CI runs every job in this same shell.
#
# Every git worktree is its own devenv project: its state (Postgres data)
# lives in its .devenv/, its ports come from its path, and it builds into its
# own target/, so no build waits for another worktree's cargo lock and
# deleting a worktree frees its build. A new worktree's target/ starts as a
# copy-on-write copy of the main checkout's (scripts/seed-target).
#
# No Rust version is written here: the toolchain is rust-toolchain.toml. No
# Flutter version either: it is player/.fvmrc, through player/flutter-version.nix.
#
# The player's tools (Flutter, wasm-pack, rqbit, git hooks) are left out in CI:
# the server jobs do not use them, and the player's CI runs through the flake.

let
  root = config.devenv.root;

  # 400 slots of 10 ports from 20000, chosen by the worktree path: the first 8
  # hex digits of sha256(path), mod 400. devenv.local.nix may pin any of them.
  hexDigit = c: lib.lists.findFirstIndex (d: d == c) null (lib.stringToCharacters "0123456789abcdef");
  hexToInt = s: lib.foldl' (acc: c: acc * 16 + hexDigit c) 0 (lib.stringToCharacters s);
  worktreeId = builtins.substring 0 8 (builtins.hashString "sha256" root);
  basePort = 20000 + (lib.mod (hexToInt worktreeId) 400) * 10;

  port = lib.toInt config.env.PORT;
  pgPort = lib.toInt config.env.MYDIA_PG_PORT;

  # GitHub Actions sets CI. There the jobs restore their compiled dependencies
  # themselves (.github/actions/nix-shell), so this shell leaves kache out;
  # there is also no main checkout to seed target/ from.
  isCI = builtins.getEnv "CI" != "";

  withPlayer = !isCI;

  # wasm32-unknown-unknown is the browser build of the p2p core.
  rustToolchain = (pkgs.rust-bin.fromRustupToolchainFile ./rust-toolchain.toml).override {
    targets = [ "wasm32-wasip2" "wasm32-unknown-unknown" ];
  };

  rqbit = import ./nix/packages/rqbit.nix { inherit pkgs; };

  # kache's shims without `clang` and `clang++`. Dart's build hooks take the
  # first clang on PATH and follow its symlinks, so a shim makes them run
  # `kache` itself, which refuses a compiler's arguments. Cargo builds use `cc`.
  kacheShims = pkgs.runCommand "kache-${pkgs.kache.version}-shims" { } ''
    mkdir -p $out
    cp -a ${pkgs.kache.shims}/bin $out/bin
    chmod u+w $out/bin
    rm -f $out/bin/clang $out/bin/clang++
  '';

  # The clang those hooks need (they accept no other compiler on Linux). Only
  # these two names: the package's own cc and c++ would shadow the shell's gcc.
  clangForDart = pkgs.runCommand "clang-for-dart" { } ''
    mkdir -p $out/bin
    ln -s ${pkgs.clang}/bin/clang ${pkgs.clang}/bin/clang++ $out/bin/
  '';
in
{
  packages = [
    rustToolchain
    pkgs.cargo-nextest
    pkgs.cargo-shear # unused dependencies (CI's lint job)
    pkgs.pkg-config
    pkgs.mold # the linker, set by the CARGO_TARGET_*_RUSTFLAGS below

    pkgs.nodejs_24
    pkgs.pnpm

    # psql and friends for the dev database, and the redis-server each relay
    # Redis test starts for itself (crates/relay/tests/support/own_redis.rs).
    pkgs.postgresql_17
    pkgs.redis

    # ffmpeg and ffprobe on PATH, as Elixir's transcoder expects.
    pkgs.ffmpeg-headless

    pkgs.iproute2
    pkgs.util-linux
    pkgs.jq
  ] ++ lib.optionals (!isCI) [
    # kache: shared compiler cache in ~/.cache/kache (RUSTC_WRAPPER below).
    pkgs.kache
    kacheShims
  ] ++ lib.optionals withPlayer [
    (import ./player/flutter-version.nix { inherit pkgs; })
    clangForDart
    # The built-in torrent engine and the audio fingerprinter, for `mydia serve`.
    rqbit
    pkgs.chromaprint
    # The player's web icon set (player/tool/gen-web-icons.sh).
    pkgs.librsvg
    # WASM components (plugin guests), and the player's browser build of the
    # p2p core (player/tool/build_web.sh).
    pkgs.wasm-tools
    pkgs.wasm-pack
    pkgs.binaryen
    # Regenerates the player's Rust-Dart bridge. Its version must be the one
    # player/rust/mydia_player_p2p/Cargo.toml pins (checked on shell entry).
    # It runs `cargo expand`.
    pkgs.flutter_rust_bridge_codegen
    pkgs.cargo-expand
    # nativeapi's build hook asks pkg-config for GTK 3, X11 and Xi, and Flutter
    # strips PKG_CONFIG_PATH, so this one carries their search path itself.
    (lib.hiPrio (import ./player/nativeapi-pkg-config.nix { inherit pkgs; }))
  ];

  env = {
    PORT = lib.mkDefault (toString basePort); # mydia serve
    VITE_PORT = lib.mkDefault (toString (port + 1)); # pnpm -C web dev, proxies /api to PORT
    MYDIA_PG_PORT = lib.mkDefault (toString (port + 2));

    # The admin URL database tests use. When nothing answers on this
    # worktree's port, shell entry reuses another worktree's answering Postgres
    # (scripts/test-postgres-url) and says so, or warns that they run on SQLite
    # only; MYDIA_REQUIRE_POSTGRES=1 makes a missing server a failure.
    MYDIA_TEST_POSTGRES_URL = "postgres://postgres@127.0.0.1:${toString pgPort}/postgres";
    # A missing ffmpeg fails the tests that need it instead of skipping them.
    MYDIA_REQUIRE_FFMPEG = "1";
    # Bare `psql` opens the dev database (devenv sets PGHOST and PGPORT).
    PGUSER = "postgres";
    PGDATABASE = "mydia_dev";

    # Playwright uses nixpkgs' browsers; @playwright/test in web/package.json
    # is pinned to this exact version (checked on shell entry).
    PLAYWRIGHT_BROWSERS_PATH = "${pkgs.playwright-driver.browsers}";
    PLAYWRIGHT_SKIP_VALIDATE_HOST_REQUIREMENTS = "1";
    MYDIA_NIX_PLAYWRIGHT_VERSION = pkgs.playwright-driver.version;

    # Link with mold. Every cargo run in this shell gets the same flags, so
    # artifacts are not built twice; it is not in .cargo/config.toml because
    # the player's release builds read that file on runners without mold.
    CARGO_TARGET_X86_64_UNKNOWN_LINUX_GNU_RUSTFLAGS = "-C link-arg=-fuse-ld=mold";
    CARGO_TARGET_AARCH64_UNKNOWN_LINUX_GNU_RUSTFLAGS = "-C link-arg=-fuse-ld=mold";

    # ring compiles C for wasm32-unknown-unknown through cc-rs, which needs an
    # unwrapped clang: the nix cc wrappers inject host flags it rejects.
    CC_wasm32_unknown_unknown = "${pkgs.llvmPackages.clang-unwrapped}/bin/clang";
    AR_wasm32_unknown_unknown = "${pkgs.llvmPackages.llvm}/bin/llvm-ar";
  } // lib.optionalAttrs withPlayer {
    PUB_CACHE = "${builtins.getEnv "HOME"}/.cache/mydia-devenv/pub-cache";
    # Where player/tool/build_web.sh looks for a cargo-installed
    # flutter_rust_bridge_codegen, before the one on PATH.
    CARGO_INSTALL_ROOT = "${config.devenv.state}/cargo-install";
  } // lib.optionalAttrs (!isCI) {
    # Every worktree of this project shares one kache store (in ~/.cache/kache),
    # so a build in one warms the others; kache's own Cargo shim also seeds a
    # new target/ from units other checkouts built. See AGENTS.md "Dev environment".
    RUSTC_WRAPPER = "${pkgs.kache}/bin/kache";
  };

  # Disposable test and dev data: no fsync, which costs seconds per initdb and
  # per test database on btrfs. Tests connect as `postgres` over TCP (trust,
  # loopback only) and create their own databases.
  services.postgres = {
    enable = true;
    package = pkgs.postgresql_17;
    listen_addresses = "127.0.0.1";
    port = pgPort;
    # The superuser is `postgres`, as tests and PGUSER expect: devenv's first
    # start already connects as PGUSER, so the role must exist from initdb on.
    initdbArgs = [
      "--locale=C"
      "--encoding=UTF8"
      "--username=postgres"
    ];
    initialDatabases = [ { name = "mydia_dev"; } ];
    settings = {
      fsync = "off";
      synchronous_commit = "off";
      full_page_writes = "off";
    };
  };

  # `mydia serve` on this worktree's PORT. SQLite by default, in
  # .devenv/state/mydia_dev.db; with
  # DATABASE_TYPE=postgres (export it, or set it in devenv.local.nix) it uses
  # the mydia_dev database of this worktree's Postgres. Its secrets, unless
  # the environment sets them, are generated once per worktree and kept in
  # .devenv/state, so sign-ins survive a restart.
  processes.mydia = {
    exec = ''
      secrets="$DEVENV_STATE/mydia-secrets"
      if [ ! -s "$secrets" ]; then
        rand() { head -c 96 /dev/urandom | base64 | tr -dc 'A-Za-z0-9' | head -c 64; }
        (umask 077 && printf 'SECRET_KEY=%s\nJWT_SECRET_KEY=%s\n' "$(rand)" "$(rand)" >"$secrets")
      fi
      # Not over a secret the environment sets under its deprecated name.
      SECRET_KEY="''${SECRET_KEY:-''${SECRET_KEY_BASE-}}"
      JWT_SECRET_KEY="''${JWT_SECRET_KEY:-''${GUARDIAN_SECRET_KEY-}}"
      export SECRET_KEY JWT_SECRET_KEY
      while IFS='=' read -r k v; do
        [ -n "''${!k-}" ] || export "$k=$v"
      done <"$secrets"
      if [ "''${DATABASE_TYPE-}" = postgres ] || [ "''${DATABASE_TYPE-}" = postgresql ]; then
        export DATABASE_HOST=127.0.0.1 DATABASE_PORT="$MYDIA_PG_PORT" DATABASE_NAME=mydia_dev DATABASE_USER=postgres
      else
        export DATABASE_PATH="''${DATABASE_PATH:-$DEVENV_STATE/mydia_dev.db}"
      fi
      # The web player, once `./dev player build` has built it.
      if [ -f "$DEVENV_ROOT/player/build/web/index.html" ]; then
        export MYDIA_PLAYER_WEB_DIR="''${MYDIA_PLAYER_WEB_DIR:-$DEVENV_ROOT/player/build/web}"
      fi
      exec cargo run --bin mydia -- serve
    '';
    after = [ "devenv:processes:postgres" ];
  };

  processes.vite = {
    exec = "exec pnpm -C web dev";
    after = [ "mydia:web-install@succeeded" ];
  };

  # Before devenv, scripts/dev-pg ran this worktree's Postgres from .dev/pg on
  # the same port, and an old shell may have left it running. Stop it on shell
  # entry so `devenv up` can bind (which checks its ports while evaluating,
  # before any task of its own runs); .dev/ can then be deleted.
  tasks."mydia:stop-legacy-postgres" = {
    exec = ''
      if [ -f "$DEVENV_ROOT/.dev/pg/data/postmaster.pid" ]; then
        echo "Stopping this worktree's old scripts/dev-pg server (.dev/pg); delete .dev/ when done with it"
        pg_ctl -D "$DEVENV_ROOT/.dev/pg/data" -m fast -w stop >/dev/null 2>&1 || true
      fi
    '';
    before = [ "devenv:enterShell" ];
  };

  # A new linked worktree's target/ starts from the main checkout's, so its
  # first build compiles only what differs between the two.
  tasks."mydia:seed-target" = lib.mkIf (!isCI) {
    exec = ''"$DEVENV_ROOT/scripts/seed-target"'';
    cwd = root;
    before = [ "devenv:enterShell" ];
  };

  # devenv's own install task writes this worktree's config path into the
  # shared .git/hooks/pre-commit, so the last worktree entered would decide for
  # all of them. Without `-c` the hook finds the active worktree's config.
  tasks."devenv:git-hooks:install" = lib.mkIf (!isCI) {
    exec = lib.mkForce ''
      if ! git rev-parse --git-dir &> /dev/null; then
        exit 0
      fi
      ${pkgs.prek}/bin/prek install -t pre-commit -t pre-push
    '';
  };
  # Never run the whole hook suite on shell entry
  # (https://github.com/cachix/devenv/issues/3184).
  tasks."devenv:git-hooks:run" = lib.mkIf (!isCI) { before = lib.mkForce [ ]; };

  # prek runs these at commit time, in this shell (.pre-commit-config.yaml is
  # generated and git-ignored).
  git-hooks.hooks = lib.mkIf (!isCI) {
    workspace-fmt = {
      enable = true;
      name = "cargo fmt (server workspace)";
      entry = "cargo fmt --all -- --check";
      files = "^(crates|parity)/.*\\.rs$";
      pass_filenames = false;
    };
    web-lint = {
      enable = true;
      name = "biome (web)";
      entry = "pnpm -C web lint";
      files = "^web/.*\\.(ts|tsx|js|mjs|json|css|html)$";
      pass_filenames = false;
    };
    player-rust = {
      enable = true;
      name = "cargo fmt + clippy (player crates)";
      entry = "scripts/check-rust.sh";
      files = "^(crates/shared/mydia_media_names|player/rust)/.*\\.rs$";
      pass_filenames = false;
    };
    plugins-check = {
      enable = true;
      name = "cargo fmt + clippy (wasm plugins)";
      entry = "scripts/check-plugins.sh";
      files = "^plugins(-extra)?/.*\\.rs$";
      pass_filenames = false;
    };
    rust-lints = {
      enable = true;
      name = "rust lint tables match rust-lints.toml";
      entry = "scripts/check-rust-lints.sh";
      files = "(^|/)(Cargo\\.toml|clippy\\.toml|rust-lints\\.toml)$|^scripts/(test-)?check[-_]rust[-_]lints";
      pass_filenames = false;
    };
    rust-dead-pub = {
      enable = true;
      name = "no unused pub items (server crates)";
      entry = "scripts/check_rust_dead_pub.py";
      files = "\\.rs$|^scripts/check_rust_dead_pub\\.py$";
      pass_filenames = false;
    };
    rust-size-budget = {
      enable = true;
      name = "no new oversized functions (rust-size-budget.toml)";
      entry = "scripts/check_rust_size_budget.py";
      files = "\\.rs$|^rust-size-budget\\.toml$|^scripts/check_rust_(size_budget|dead_pub)\\.py$";
      pass_filenames = false;
    };
    dart-format = {
      enable = true;
      name = "dart format";
      entry = "dart format --set-exit-if-changed --line-length 80";
      files = "\\.dart$";
      excludes = [ "\\.(g|freezed)\\.dart$" ];
    };
    dart-analyze = {
      enable = true;
      name = "dart analyze";
      entry = "dart analyze --fatal-infos";
      files = "\\.dart$";
      excludes = [ "\\.(g|freezed)\\.dart$" ];
      pass_filenames = false;
    };
    no-scratch-docs = {
      enable = true;
      name = "no scratch docs";
      entry = "scripts/check-no-scratch-docs.sh";
      pass_filenames = false;
      always_run = true;
    };
    # The name is "Mydia" in prose; lowercase is for the wordmark and
    # identifiers (design/brand/README.md, "Name").
    brand-name = {
      enable = true;
      name = "brand name casing";
      entry = "scripts/check-brand-name.sh";
      pass_filenames = false;
      files = "^(player/lib/l10n/app_en\\.arb|site/src/|docs/.*\\.md$|README\\.md$|scripts/check-brand-name)";
    };
    # Pushes the pushed commit's CI outputs to the CI binary cache in the
    # background. A no-op without ~/.config/mydia/niks3-token; never blocks a
    # push. MYDIA_NIX_PUSH=builds (default), all, or off.
    nix-cache-push = {
      enable = true;
      name = "push CI build outputs to cache.mydia.dev";
      entry = "scripts/nix-cache-push-hook.sh";
      stages = [ "pre-push" ];
      pass_filenames = false;
      always_run = true;
    };
  };

  # GraphQL and Riverpod codegen for the player: `devenv up flutter-codegen`.
  processes.flutter-codegen = lib.mkIf withPlayer {
    exec = "cd player && flutter pub get && exec flutter pub run build_runner watch";
    start.enable = false;
  };

  tasks."mydia:web-install" = {
    exec = "pnpm -C web install --frozen-lockfile";
    cwd = root;
    execIfModified = [
      "web/package.json"
      "web/pnpm-lock.yaml"
    ];
  };

  enterShell = ''
    # kache's shims (cargo, cc, rustdoc) go through the cache; they must come
    # before the real toolchain on PATH. `KACHE_DISABLED=1` bypasses kache.
    ${lib.optionalString (!isCI) "export PATH=\"${kacheShims}/bin:$PATH\""}
    # Database tests use MYDIA_TEST_POSTGRES_URL: this worktree's Postgres when
    # it answers, otherwise another worktree's answering server, otherwise a
    # loud warning that they will run on SQLite only. scripts/test-postgres-url
    # makes the choice (an explicit non-worktree URL is never replaced).
    # Postgres refuses to run as root, as cloud sessions do.
    __mydia_start="devenv up -d postgres"
    [ "$(id -u)" != 0 ] || __mydia_start="scripts/cloud-postgres"
    __mydia_pg="$("$DEVENV_ROOT/scripts/test-postgres-url" 2>/dev/null || true)"
    if [ -n "$__mydia_pg" ] && [ "$__mydia_pg" != "$MYDIA_TEST_POSTGRES_URL" ]; then
      echo "mydia: no Postgres on this worktree's port $MYDIA_PG_PORT; using $__mydia_pg (start this worktree's with: $__mydia_start)" >&2
      export MYDIA_TEST_POSTGRES_URL="$__mydia_pg"
    elif [ -z "$__mydia_pg" ]; then
      echo "mydia: WARNING: no Postgres answers at $MYDIA_TEST_POSTGRES_URL; database tests will run on SQLite only (start one with: $__mydia_start)" >&2
    fi
    unset __mydia_pg __mydia_start
    # @playwright/test must match nixpkgs' browsers exactly.
    __locked="$(grep -oE "'@playwright/test@[^']+'" "$DEVENV_ROOT/web/pnpm-lock.yaml" 2>/dev/null | head -n1 | sed -E "s/.*@([^']+)'/\1/")"
    if [ -n "$__locked" ] && [ "$__locked" != "$MYDIA_NIX_PLAYWRIGHT_VERSION" ]; then
      echo "mydia: web/pnpm-lock.yaml has @playwright/test $__locked but the shell's browsers are for $MYDIA_NIX_PLAYWRIGHT_VERSION; pin @playwright/test to $MYDIA_NIX_PLAYWRIGHT_VERSION" >&2
    fi
    unset __locked
    ${lib.optionalString withPlayer ''
      # Another version would silently regenerate every binding at that version.
      __frb="$(sed -n 's/^flutter_rust_bridge = "=\(.*\)"$/\1/p' "$DEVENV_ROOT/player/rust/mydia_player_p2p/Cargo.toml" 2>/dev/null || true)"
      if [ -n "$__frb" ] && [ "$__frb" != "${pkgs.flutter_rust_bridge_codegen.version}" ]; then
        echo "mydia: the player pins flutter_rust_bridge $__frb but the shell's codegen is ${pkgs.flutter_rust_bridge_codegen.version}; do not regenerate the bridge with it" >&2
      fi
      unset __frb
    ''}
  '';
}

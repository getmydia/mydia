# Repository guards that read files and nothing else.
#
#   guards          the file-only steps of ci.yml's old `Guards` job: the Rust
#                   toolchain pin, the Rust lint tables, the Docker
#                   build-identity placement and the rule that no Elixir
#                   code comes back outside parity/. The step that runs yq over the
#                   workflows (the required-check aggregators) stays in the
#                   `Guards` job: a check over .github/workflows would rerun
#                   on every workflow edit for no gain.
#   ci-crate-list   scripts/check-rust.sh's manifest glob and the crate list
#                   in nix/ci/rust.nix name the same crates.
#
# Each guard strips full-line comments before matching where the original
# step did. Matching the raw source has already caused two defects: a guard
# regex that matched the comment explaining the code it described, and a
# guard search string that appeared verbatim in a comment inside the block it
# scans. Both would have made CI permanently red, and the workaround each
# time (contorting the prose to dodge the guard) is backwards; narrowing a
# guard's regex to avoid a comment also opens an evasion gap in the code
# match.
{ ... }:

{
  perSystem = { pkgs, lib, ci, ciRust, ... }:
    let
      inherit (ci) sources;
      fs = lib.fileset;
      root = ../..;

      checkLib = import ./check-lib.nix { inherit pkgs; };

      check = { name, set, script, inputs ? [ ] }:
        checkLib.mkLogCheck {
          inherit name script;
          env = { LANG = "C.UTF-8"; };
          src = sources.toSource set;
          nativeBuildInputs = inputs;
        };

      # Every Cargo manifest and clippy config in the tree: the lint-table
      # guard walks the whole repo for both.
      lintManifests = fs.fileFilter
        (f: f.name == "Cargo.toml" || f.name == "clippy.toml" || f.name == ".clippy.toml")
        root;

      # Elixir belongs to master. What a parity tool needs to drive master's
      # code lives under parity/; a merge from master that brings anything else
      # back lands here.
      elixirFiles = fs.intersection (fs.gitTracked root) (fs.fileFilter
        (f: f.hasExt "ex" || f.hasExt "exs" || f.hasExt "heex" || f.hasExt "eex" || f.hasExt "leex"
          || f.name == "mix.lock")
        root);

      nixCrateList = pkgs.writeText "rust-nix-crate-dirs" (lib.concatLines (lib.filter
        (d: lib.hasPrefix "crates/shared/" d || lib.hasPrefix "player/rust/" d)
        ciRust.crateDirs));
    in
    {
      ciChecks.guards = check {
        name = "guards";
        set = fs.unions [
          (root + "/Dockerfile")
          (root + "/devenv.nix")
          (root + "/nix/devShells/flake-module.nix")
          (root + "/player/flatpak")
          (root + "/player/appimage")
          elixirFiles
          (root + "/rust-lints.toml")
          (root + "/scripts/check-rust-lints.sh")
          (root + "/scripts/check_rust_lints.py")
          (root + "/scripts/test-check-rust-lints.sh")
          lintManifests
        ];
        inputs = [ pkgs.python3 pkgs.git pkgs.gawk ];
        script = ''
          FAIL=0

          # The Rust version lives in rust-toolchain.toml alone. Each
          # pattern matches one mechanism that used to hold a hand-copied
          # pin. Keep them narrow; these files are full of unrelated
          # NDK and build-tools versions. See issue #252.
          echo "==> Rust toolchain pin"
          if grep -nE -- '--default-toolchain[[:space:]]+[0-9]' Dockerfile; then
            echo "::error::Dockerfile pins a Rust version; it must come from rust-toolchain.toml"
            FAIL=1
          fi
          # Matches a quoted literal (rust-bin.stable."1.96.0") but not an
          # interpolated channel (rust-bin.stable.''${rustChannel}), which is
          # how the Android shell reads the pin.
          if grep -nE 'rust-bin\.[a-z]+\."' nix/devShells/flake-module.nix; then
            echo "::error::the Android shell names a Rust version; read it from rust-toolchain.toml"
            FAIL=1
          fi
          if grep -nE '^[[:space:]]*version[[:space:]]*=[[:space:]]*"[0-9]' devenv.nix; then
            echo "::error::devenv.nix names a version literal; read it from rust-toolchain.toml"
            FAIL=1
          fi
          # The Flatpak build installs rustup with --default-toolchain none
          # and lets it resolve rust-toolchain.toml, so nothing under
          # player/flatpak may name a channel.
          if grep -rnE -- '--default-toolchain[[:space:]]+[0-9]|^[[:space:]]*channel[[:space:]]*=' player/flatpak/ player/appimage/; then
            echo "::error::player/flatpak or player/appimage pins a Rust version; rustup resolves rust-toolchain.toml on its own"
            FAIL=1
          fi

          # Every first-party crate carries a copy of rust-lints.toml's
          # tables. The negative test lists the manifests with git ls-files.
          echo "==> Rust lint tables"
          patchShebangs --build scripts > /dev/null
          git init --quiet
          git add -A
          scripts/check-rust-lints.sh || FAIL=1
          scripts/test-check-rust-lints.sh || FAIL=1

          # BUILD_COMMIT's value changes on every commit, and BuildKit folds
          # a RUN's environment into its cache key. Declared above the layer
          # that compiles the dependencies it makes that layer uncacheable;
          # declared below the server's own build it never reaches the binary,
          # and the version silently loses its commit. Comments are blanked
          # rather than deleted, so line numbers survive.
          echo "==> Docker build-identity placement"
          scrub="$TMPDIR/Dockerfile.scrubbed"
          sed 's/^[[:space:]]*#.*//' Dockerfile > "$scrub"

          find_line() { grep -nE "$1" "$scrub" | head -1 | cut -d: -f1 || true; }

          deps=$(find_line '^RUN cargo chef cook')
          comp=$(find_line '^RUN cargo build --release --locked -p mydia-server')
          argline=$(find_line '^ARG BUILD_COMMIT')
          envline=$(find_line '^ENV BUILD_COMMIT')

          if [ -z "$deps" ] || [ -z "$comp" ] || [ -z "$argline" ] || [ -z "$envline" ]; then
            echo "::error::Docker build-identity guard lost an anchor (cook:$deps build:$comp ARG:$argline ENV:$envline); update the guard in nix/ci/guards.nix"
            FAIL=1
          else
            for line in "$argline" "$envline"; do
              if [ "$line" -lt "$deps" ] || [ "$line" -gt "$comp" ]; then
                echo "::error file=Dockerfile,line=$line::BUILD_COMMIT must be declared between 'cargo chef cook' (line $deps) and the server's 'cargo build' (line $comp)"
                FAIL=1
              fi
            done
          fi

          echo "==> No Elixir outside parity/"
          stray=$(find . -path ./parity -prune -o -path ./.git -prune -o -type f \
            \( -name '*.ex' -o -name '*.exs' -o -name '*.heex' -o -name '*.eex' -o -name '*.leex' -o -name mix.lock \) -print)
          if [ -n "$stray" ]; then
            echo "$stray"
            echo "::error::Elixir files outside parity/ (listed above). The server is Rust on this branch; port the change instead."
            FAIL=1
          fi

          exit "$FAIL"
        '';
      };

      # The two lists, one directory per line, compared as sorted text.
      ciChecks.ci-crate-list = check {
        name = "ci-crate-list";
        set = fs.unions [
          (root + "/scripts/check-rust.sh")
          (fs.fileFilter (f: f.name == "Cargo.toml") (root + "/crates/shared"))
          (fs.fileFilter (f: f.name == "Cargo.toml") (root + "/player/rust"))
        ];
        script = ''
          bash scripts/check-rust.sh --list | sort > "$TMPDIR/script"
          sort ${nixCrateList} > "$TMPDIR/nix"
          if ! diff -u --label scripts/check-rust.sh "$TMPDIR/script" \
            --label nix/ci/rust.nix "$TMPDIR/nix"; then
            echo "::error::scripts/check-rust.sh and nix/ci/rust.nix list different crates (lines above: - only in the script's glob, + only in rust.nix). Add the crate to the crates list in nix/ci/rust.nix, or remove the stale entry."
            exit 1
          fi
          echo "scripts/check-rust.sh and nix/ci/rust.nix agree on $(wc -l < "$TMPDIR/script") crates"
        '';
      };
    };
}

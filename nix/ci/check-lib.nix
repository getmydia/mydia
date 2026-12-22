# Helpers the check files share. Plain functions of pkgs, imported directly.
{ pkgs }:

rec {
  # A writable HOME in the sandbox.
  setupHome = ''
    export HOME=$TMPDIR/home
    mkdir -p $HOME
  '';

  # A check whose output is its log ($out/<log>), so a cached result stays
  # readable.
  mkLogCheck = { name, src, env, nativeBuildInputs, script, log ? "log" }:
    pkgs.stdenv.mkDerivation {
      inherit name env src nativeBuildInputs;
      dontConfigure = true;
      dontInstall = true;
      buildPhase = ''
        runHook preBuild
        ${setupHome}
        mkdir -p $out
        (
          set -euo pipefail
          ${script}
        ) 2>&1 | tee $out/${log}
        test "''${PIPESTATUS[0]}" = 0
        runHook postBuild
      '';
    };
}

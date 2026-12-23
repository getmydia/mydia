# Using CI builds

The `CI / Platforms` workflow builds a downloadable Windows player and an Android
APK. It runs on every push to `master`, and on a pull request only when it touches
a platform's own files: `player/windows/`, `player/android/`, the player's Rust
crates or a lock file. For any other branch, start it by hand:

```bash
gh workflow run ci-platforms.yml -R getmydia/mydia --ref <branch>
```

An automatic run skips the APK when one was already built from the same inputs. A
run you start by hand always builds it. These builds are the fastest way to try a
change before it reaches a release.

CI builds are not release builds.  The Windows build is unsigned and the APK
carries a debug key.

Artifacts are kept for 7 days.

## Finding a run

```bash
gh run list --workflow=ci-platforms.yml -R getmydia/mydia --limit 10
```

Take the run ID from the leftmost column of the row you want.

## macOS

CI does not build the macOS player on pushes or pull requests, because macOS
runners are scarce. To try a change on a Mac, build it from your checkout with
`./dev player macos build`, or use the DMG from a release. Maintainers can build
a signed DMG of a branch with the `Player / On-Demand Build` workflow:

```bash
gh workflow run player-ondemand.yml -R getmydia/mydia \
  --ref <branch> -f ref=<branch> \
  -f build_macos=true -f build_ios=false -f build_android=false
```

Name the branch in both places: `--ref` picks the workflow file, and `ref` picks
the commit to build, which is `master` when left out. iOS and Android are on by
default, and an iOS build is uploaded to TestFlight.

## Linux

CI publishes no Linux build. It still compiles the player for Linux on every
change, but in a Nix build whose libraries live in the Nix store, so the result
runs nowhere else. To try a change on Linux, build it from your checkout, or
use the tarball, AppImage or Flatpak from a release.

## Windows

```bash
gh run download <run-id> -R getmydia/mydia -n mydia-player-windows-release -D mydia-player
```

Run `mydia-player\mydia-player.exe` from the extracted directory. The build is
unsigned, so SmartScreen shows a warning; choose "More info" then "Run anyway".

## Android

```bash
gh run download <run-id> -R getmydia/mydia -n mydia-player-android-apk
adb install -r app-release.apk
```

The APK is signed with a debug key, so it will not upgrade over a Play Store or
release install. Uninstall the release build first if `adb install` reports a
signature mismatch.

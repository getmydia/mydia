# Player packaging: Windows, iOS, fastlane, AppImage

## The Windows player ships without the VC++ runtime

A Flutter Windows release build links against the Visual C++ 2015-2022 runtime
(`msvcp140.dll`, `vcruntime140.dll`, `vcruntime140_1.dll`), which is not part of a
clean Windows 11 install. Nothing in mydia ships or installs it.

`player/windows/installer.iss` has no redist handling at all: `[Files]` globs
`{#BuildDir}\*` into `{app}` and there is no `[Run]` entry for
`vc_redist.x64.exe`. `PrivilegesRequired=lowest` means a per-user install with no
UAC, so the installer could not run the redist even if it wanted to. The
app-local fix is the compatible one: copy the three runtime DLLs into the Release
dir in CI, where both the raw `mydia-player-windows-release` artifact and the Inno
Setup installer pick them up automatically. Microsoft's redist rights permit
app-local deployment.

Confirmed 2026-08-25 by running the CI `mydia-player-windows-release` bundle on a
fresh Windows 11 VM, where it fails immediately with "msvcp140.dll was not found".
Grepping `*.md`, `*.yml`, `*.iss` and `*.dart` for `vc_redist|msvcp140` returns
nothing, so the requirement is undocumented as well as unhandled.

Developer machines and `windows-latest` CI runners already have the redist, so
every build and automated check passes. Only a clean end-user machine hits it,
which is why it can survive releases unnoticed. Until this lands, testing a
Windows build on a fresh VM needs `vc_redist.x64.exe`
(https://aka.ms/vs/17/release/vc_redist.x64.exe) run once first.

## The Windows libmpv is a current shinchiro build

media_kit's `media_kit_libs_windows_video` ships mpv 0.36 (2023), too old for
`gpu-next` HDR output on d3d11. The player depends on
`media_kit_hdr_libs_windows` instead, from github.com/getmydia/media_kit_hdr,
which downloads a release of shinchiro/mpv-winbuild-cmake (currently
`20261204`, mpv 0.42, the plain `x86_64` build) and verifies its hashes. Its
README (`packages/media_kit_hdr_libs_windows/README.md` there) has the bump
steps; after one, run `integration_test/windows_libmpv_test.dart`.

That build is GPLv3, not LGPL: its statically linked FFmpeg is configured with
`--enable-gpl --enable-version3`. Distributing the Windows player must follow
GPLv3 terms for `libmpv-2.dll`, which means shipping or offering the
corresponding source, not only the build recipe. For release `20261204` that is:

- mpv at commit `97f1d50712` (the `git-97f1d50712` in the archive name), from
  github.com/mpv-player/mpv.
- shinchiro/mpv-winbuild-cmake at release tag `20261204`
  (github.com/shinchiro/mpv-winbuild-cmake), whose `packages/*.cmake` name
  every library the DLL links.

The recipe's FFmpeg and libplacebo packages (and some others) name no git tag,
so they fetch the branch head at build time; checking the tag out later does not
reproduce that source. Pin every package to the revision the release built:

- the recipe itself at `75033c1e5b`, the commit release `20261204` was built
  from (its workflow run started `2026-12-04T00:00:02Z`);
- FFmpeg at `2c28a8c9a` (the `git-2c28a8c9a` in the release's FFmpeg asset
  names);
- every other git package at its last commit before that run started
  (`git rev-list -1 --before=2026-12-04T00:00:02Z HEAD` in its checkout);
  packages fetched as tarballs are pinned by URL and hash in
  `packages/*.cmake` already.

Procedure: configure an `x86_64` build directory of the recipe at `75033c1e5b`
as its README describes and run `ninja download`, which fetches every
package's source without compiling. Check each git package out at the revision
above (mpv at `97f1d50712`), then pack every package source into one archive.
The archive changes only when the pin does. `docs/contributing/releasing.md`
uploads it to every draft release before the release workflow publishes.
Answer any request for the source with the same archive. The build recipe is
how the DLL is reproduced and does not replace the source. macOS and iOS use
their own libmpv, from `media_kit_hdr_libs_macos` and `media_kit_hdr_libs_ios`.

## Getting a Windows VM for player testing

`compose.windows.yml` at the repo root runs a `dockurr/windows` VM. Web viewer on
:8006, RDP on :3389, user `Docker` with password `password`. Windows installs
itself unattended, which took about 20 minutes on this machine, most of it the
8.4 GB ISO.

Do not build inside the VM. Player CI already publishes a self-contained
`mydia-player-windows-release` artifact of about 40 MB, carrying its own
`flutter_windows.dll`, `libmpv-2.dll` and `mydia_player_p2p.dll`. Drop it in
`player/build/windows-ci/` and it appears in the guest at
`\\host.lan\Data\build\windows-ci\`, because compose mounts `./player` as `/data`
and samba exports `/data` as the `Data` share. That skips the roughly 20 minutes
`player/windows-vm-scripts/install.bat` spends on Chocolatey, Flutter and the VS
build tools.

A freshly installed Windows is missing two things the player needs. One is the
VC++ runtime above, which is a real shipping bug. The other is most root CAs:
pairing fails with
`HandshakeException ... CERTIFICATE_VERIFY_FAILED unable to get local issuer certificate`.
Windows ships a minimal root store and fetches the rest on demand through
Automatic Root Certificates Update, triggered by CryptoAPI chain building. Dart
reads the local store snapshot and never triggers that fetch, so it cannot reach
GTS Root R4 and the relay's chain does not validate. Fix from the guest's
PowerShell with no admin needed:
`Invoke-WebRequest https://relay.mydia.dev -UseBasicParsing`. A 404 is the success
signal, meaning TLS completed and the relay simply has no route at `/`. Opening
the URL once in Edge does the same. Relaunch the player afterwards, since Dart
snapshots the trust store at startup.

Before blaming either on the relay, check the server chain from Linux with
`openssl s_client -connect relay.mydia.dev:443 -servername relay.mydia.dev -showcerts`.
It serves a complete chain and verifies clean, and the pairing path in
`player/lib/core/relay/relay_api_client.dart` uses a bare `http.Client()` with no
pinning, so any cert failure there is the client's trust store.
`pinned_http_client.dart` is for your own instance's self-signed cert, not the
relay.

Two signals mislead you while it installs, and both look authoritative:

- "Windows started successfully" in the container log means QEMU booted, not that
  Setup finished. Waiting on it returns in seconds, long before the guest exists.
  Real progress shows as growth in `du -sh data.img` inside the volume.
- dockurr's own `/run/check.sh` guest probe (`curl http://172.30.0.2:80`) never
  answered here, even with Windows fully booted and usable. Do not use it as a
  readiness signal on this host; look at the screen on :8006.

They are wrong in opposite directions, so an automated wait either fires instantly
or never.

This host is btrfs everywhere, which the image warns about on startup. Disable
copy-on-write on the volume before Setup writes to the disk image, or the install
runs slowly and can corrupt. `chattr` is not on NixOS's system PATH; it lives at
`/nix/store/*e2fsprogs*/bin/chattr`. The compose file header carries the exact
recipe.

## fastlane lockfiles must resolve under Ruby 3.2

`release.yml` runs both fastlane jobs with `ruby/setup-ruby@v1` at
`ruby-version: '3.2'`. If you regenerate `player/ios/Gemfile.lock` or
`player/android/Gemfile.lock` with a newer local Ruby (devenv ships 3.4), bundler
on the runner discards the lockfile and re-resolves, then fails on whichever gem
needs a newer Ruby. Fixing one gem surfaces the next: pinning `excon < 1.7.0`
(needs 3.3) produced `rbs 4.2.0` (needs 3.3) on the following run.

Resolve in a matching container instead, and then no pins are needed at all:

```bash
docker run --rm -v "$PWD/player/android:/w" -w /w ruby:3.2 \
  sh -c "bundle lock --update; bundle lock --add-platform x86_64-linux; bundle lock --add-platform arm64-darwin-24"
```

Under Ruby 3.2 bundler picks `excon 1.6.0` and `rbs 4.1.3` on its own. Both
`PLATFORMS` entries are required: `x86_64-linux` for the ubuntu CI runners (the
lockfiles historically listed only `arm64-darwin-24` and `ruby`) and
`arm64-darwin-24` for the macOS iOS builds.

Ruby 3.2 went EOL in March 2026, and fastlane 2.238.0 warns it will soon require
3.3.0 or newer. Bumping `release.yml` would remove this whole class of problem,
but it changes the workflow that signs and ships players.

Verify a change the way CI will:

```bash
docker run --rm -e FASTLANE_OPT_OUT_USAGE=1 -v "$PWD/player/ios:/w" -w /w ruby:3.2 \
  sh -c "bundle install --jobs 4 && bundle exec fastlane lanes"
```

## Flutter's iOS deployment-target migrator only raises

`packages/flutter_tools/lib/src/ios/migrations/ios_deployment_target_migration.dart`
in the Flutter SDK runs on every `flutter build ios` and does two things worth
knowing before touching an iOS deployment target.

It only raises, never lowers. It rewrites `IPHONEOS_DEPLOYMENT_TARGET` and
`platform :ios,` values of 8.0, 9.0, 11.0 and 12.0 up to 13.0 and leaves anything
else untouched, so setting a target above 13.0 is safe.

It deletes `MinimumOSVersion` from `ios/Flutter/AppFrameworkInfo.plist` when that
key holds 8.0, 9.0, 11.0, 12.0 or 13.0, replacing it with an empty string rather
than bumping it. Current templates omit the key entirely, so `App.framework` takes
its minimum from the build setting. A copy still sitting in the repo is dead
weight that Flutter strips at build time, so it never reaches a shipped artifact
and is misleading to read.

The match is on exact text including two-space indentation, so a reformatted plist
silently stops being migrated.

The practical consequence: the app binary's `MinimumOSVersion` comes from the
project-level `IPHONEOS_DEPLOYMENT_TARGET` in `project.pbxproj`, not from the
Podfile and not from that plist. Chasing an ITMS-90068 warning means changing the
pbxproj, and the other files matter only for keeping Pods consistent.

Verified against the SDK pinned by `player/.fvmrc` on 2026-08-07 while fixing
ITMS-90068 (PR #367). No PR-level iOS build exists to catch a mistake here:
`ci-player.yml` covers Windows, `ci.yml` covers Linux and Android, and macOS and
iOS build only in `release.yml` and `player-ondemand.yml`.

## Beta and dev builds are branded by `tool/apply-channel.sh`

Every platform workflow runs `player/tool/apply-channel.sh <version>` before
`flutter build`, through the shared `.github/actions/player-flutter-prep`
action. A `-beta.N` version becomes "Mydia Player Beta" with an amber
ribboned icon, `-dev.N` becomes "Mydia Player Dev" with a red one, and anything
else is left alone. It rewrites eight display-name sites in place, regenerates
launcher icons with `flutter_launcher_icons -f tool/launcher-icons/<channel>.yaml`,
and exports `MYDIA_CHANNEL` for `--dart-define`, which drives the in-app
BETA/DEV pill (`ChannelBadge`) and `BuildChannel.appName`.

App identity is never touched. Changing `dev.mydia.player`, the Windows
`AppId` or `PRODUCT_NAME` per channel would break in-place track switching.

When a display-name site is reworded, the script fails the build rather than
ship a beta under the stable name. Update its regex, and
`tool/test/apply-channel-test.sh`, which CI runs.

To change the ribbon, edit `assets/icon{,_ios,_macos}-{beta,dev}.svg` (and
`assets/icon-foreground-{beta,dev}.svg`, where the adaptive icon shows the
channel as the mark's colour because launchers mask a ribbon away) and run
`tool/gen-channel-icons.sh` (needs `rsvg-convert`). Commit the PNGs. Every icon
source and where it ships is listed in `design/brand/README.md`.

A local `flutter run` has no define and shows the DEV pill, but keeps the
stable native name and icon. Run the script by hand for the full treatment;
`git checkout -- player/ && rm -f player/.build-channel` undoes it. The
marker file is ignored by git, and a leftover one makes the next local Flatpak
build use the old channel.

## The Linux AppImage builds its own mpv on Ubuntu 22.04

`player/appimage/build.sh` runs in `ubuntu:22.04`, which sets the glibc floor at
2.35: Debian 12, RHEL 9, Mint 21 and anything newer. Building on a newer image
raises that floor for every user, so the base moves only on purpose.

22.04's own mpv is 0.34 with FFmpeg 4.4. media_kit would load it (it tries
`libmpv.so`, `libmpv.so.2`, then `libmpv.so.1`), but it is years behind the
Flatpak. So the build compiles FFmpeg, libass, libplacebo and mpv. The last
three come from `player/flatpak/dev.mydia.player.yml` (libass and libplacebo by
tag, mpv by commit), read by `player/appimage/pins.sh`, so the two Linux
packages play through the same mpv; `player/appimage/test/pins-test.sh` fails if
the manifest changes shape. FFmpeg is pinned in `pins.sh` itself, because the
Flatpak takes it from the GNOME runtime. mpv at the pinned commit needs FFmpeg
6.1 or newer (libavcodec 60.31.102), meson 1.3 or newer and libplacebo 7.387.0
or newer, which is why all three come from outside apt. So is Wayland: it needs
libwayland-client 1.23 and wayland-protocols 1.38 to configure, against
22.04's 1.20 and 1.25. The AppImage bundles protocols 1.48: below 1.44 the
pinned commit does not compile, because it calls a colour-representation
destructor under a 1.41 guard.

mpv is the one exception to "tags in the manifest": both Linux packages pin
it to a master commit, not a release tag. The commit carries the gpu-next
renderer for mpv's render API (`3e8aa53ec`), which Linux HDR output needs and
no release contains yet. The manifest's mpv source therefore has a `commit:` and
no `tag:`, `pins.sh` prints `MPV_COMMIT` with an empty `MPV_TAG`, and `build.sh`
fetches that sha with `git fetch --depth 1`. libplacebo moved to v7.387.0 with
it, the floor of that mpv. At the first release containing `3e8aa53ec`, set
`tag:` to that release and `commit:` to the commit its tag points to, in the
same change: `build.sh` fetches `MPV_COMMIT`, not the tag, and flatpak-builder
refuses a `tag:` and `commit:` that disagree. Then delete this paragraph.

The AppImage bundles nothing on the AppImage project's
[excludelist](https://github.com/AppImageCommunity/pkg2appimage/blob/master/excludelist):
the GL/EGL stack, X11/xcb, fontconfig, freetype, ALSA and the rest are the
host's. A bundled GL stack runs on a bare container and nowhere else properly:
it forces software rendering and breaks NVIDIA outright. An early draft of the
build did exactly that to get the smoke test green, so the rule is written down
here. The
single exception is libwayland-client, which must be the bundled 1.23 for the
reason above. The runner's `G_CONNECT_DEFAULT` needs GLib 2.74, and 22.04 has
2.72, so `my_application.cc` defines it when GLib does not.

libplacebo is built without Vulkan. media_kit_video draws through mpv's OpenGL
render API, and Vulkan would pull in shaderc and glslang for nothing.

`AppRun` sets `LIBMPV_LIBRARY_PATH` to the bundled `libmpv.so.2`. media_kit
checks it before any library name; without it, a host with `libmpv-dev`
installed resolves media_kit's first guess, `libmpv.so`, to the host's mpv.

GitHub runners and containers have no FUSE, so CI runs the image with
`APPIMAGE_EXTRACT_AND_RUN=1`. `smoke-test.sh` runs it under Xvfb for ten
seconds, then extracts it and runs `ldd` over every bundled ELF, because
media_kit dlopens libmpv and a short run proves only what it loaded. CI runs it
in a fresh `ubuntu:22.04` with `--install-host-baseline`, which installs the
excludelist's libraries and nothing else. Running it in the build image proves
nothing, since the `-dev` packages there supply whatever the AppImage forgot.
When it fails on a library outside the baseline, bundle that library; never
add to the baseline to get it passing.

Build locally with:

    docker run --rm -v "$PWD:/src" -w /src \
      -v "$(git rev-parse --git-common-dir):$(git rev-parse --git-common-dir)" \
      -v "$HOME/.cache/mydia-mpv-prefix:/opt/mpv-prefix" \
      -e HOST_UID="$(id -u)" -e HOST_GID="$(id -g)" \
      ubuntu:22.04 player/appimage/build.sh

The `--git-common-dir` mount is for worktrees, whose `.git` file points at the
main checkout by absolute path. The prefix mount keeps the mpv stack between
runs. The container's `pub get` rewrites `player/.dart_tool/package_config.json`
with `/src/...` paths, so every host test fails to find `flutter_test`
afterwards; run `./dev flutter pub get` before testing again. Then smoke-test it
the way CI does:

    docker run --rm -v "$PWD:/src:ro" -w /src ubuntu:22.04 \
      player/appimage/smoke-test.sh --install-host-baseline \
      player/build/appimage/Mydia_Player-x86_64.AppImage

The AppImage updates itself from the `linux-appimage` slot of
`releases.json`. `AppImageUpdater` downloads beside the `.AppImage` file,
checks the ELF and AppImage type 2 magic, and renames over it, so the file keeps
its name and desktop entries from AppImageLauncher or Gear Lever keep working.
A tarball install reads the `linux` slot and never sees an AppImage.

## Google Drive backup needs client ids at build time

Google Drive appears as a backup store only on platforms whose OAuth client id
was passed with `--dart-define`; an empty define hides it there. No client id
or secret is committed.

| Platform | Defines |
| --- | --- |
| Android phones | `MYDIA_GDRIVE_CLIENT_ID_ANDROID` |
| iOS | `MYDIA_GDRIVE_CLIENT_ID_IOS` |
| macOS, Linux, Windows | `MYDIA_GDRIVE_CLIENT_ID_DESKTOP`, `MYDIA_GDRIVE_CLIENT_SECRET_DESKTOP` |
| Android TV | `MYDIA_GDRIVE_CLIENT_ID_TV`, `MYDIA_GDRIVE_CLIENT_SECRET_TV` |

The desktop and TV secrets belong to Google "installed app" clients and are
not confidential, but they still stay out of git.

Android needs nothing beyond the define: Google identifies the app by its
package name and signing certificate SHA-1, registered on the Android client.
No `serverClientId` is set, because Drive access is authorized on the device.

iOS also needs the reversed client id as a URL scheme, which a define cannot
reach. `ios/Runner/Info.plist` reads it from the `GOOGLE_REVERSED_CLIENT_ID`
build setting, empty by default in `ios/Flutter/{Debug,Release}.xcconfig`.
Set it in the git-ignored `ios/Flutter/GoogleClient.xcconfig`, which both
include when present:

    GOOGLE_REVERSED_CLIENT_ID=com.googleusercontent.apps.<the id's first part>

The Runner target's **Check or Strip Google URL Scheme** build phase fails fast
if `MYDIA_GDRIVE_CLIENT_ID_IOS` is set in `--dart-define` while
`GOOGLE_REVERSED_CLIENT_ID` is empty, and strips the empty `CFBundleURLTypes`
entry from the built `Info.plist` when neither is configured.

## iCloud backup is opt-in per build

The iCloud backup store (`lib/core/backup/cloud/cloudkit_backend.dart`, over
`CloudKitPlugin.swift` in each Runner target) keeps slots in the CloudKit
container `iCloud.dev.mydia.player`: private database, zone `Backup`, record
type `Slot`. It learns of other devices' writes from silent pushes of the
`backup-changes` database subscription.

iCloud and push are restricted entitlements. An app signed with them needs a
development team and a provisioning profile that grants them, which ad-hoc
contributor builds and the current release workflows do not have. So iCloud
is off by default: builds sign with the plain entitlements, and
`CloudKitBackend.isEnabled()` answers false, which hides iCloud in the app.
Every release keeps it hidden until the steps below are done.

The switch is the build setting `MYDIA_CLOUDKIT` (`NO` by default):

| | Default | Override (git-ignored) | Entitlements when `YES` |
| --- | --- | --- | --- |
| iOS | `ios/Flutter/{Debug,Release}.xcconfig` | `ios/Flutter/CloudKit.xcconfig` | `ios/Runner/RunnerCloudKit.entitlements` (none when `NO`) |
| macOS | `macos/Runner/Configs/AppInfo.xcconfig` | `macos/Runner/Configs/CloudKit.xcconfig` | `macos/Runner/{DebugProfile,Release}CloudKit.entitlements` |

The override holds one line:

    MYDIA_CLOUDKIT = YES

`CODE_SIGN_ENTITLEMENTS` picks the file from it, and `Info.plist` passes it on
as `MydiaCloudKitEnabled`. With anything but `YES` the Swift plugin never
touches CloudKit: `isEnabled` is false, `accountStatus` answers `disabled`
and every other method fails with `unavailable`.

To opt in:

1. In the Apple developer account, create the container
   `iCloud.dev.mydia.player` (Certificates, Identifiers and Profiles, iCloud
   Containers). Turn on iCloud (CloudKit, with that container) and Push
   Notifications for the `dev.mydia.player` App ID.
2. Sign with the team: iOS already sets `DEVELOPMENT_TEAM`. macOS signs ad
   hoc (`CODE_SIGN_IDENTITY = "-"`) and needs a team and identity for an
   opted-in build.
3. Regenerate the provisioning profiles after the capability change: the iOS
   App Store profile CI installs (`IOS_PROVISIONING_PROFILE_BASE64`), and a
   macOS Developer ID profile.
4. In CI, write the override file before building. On macOS,
   `player-macos.yml` re-signs with
   `codesign --entitlements macos/Runner/Release.entitlements`; an opted-in
   release must sign with `ReleaseCloudKit.entitlements` and embed the
   Developer ID profile as `Contents/embedded.provisionprofile`, or macOS
   refuses to launch it.
5. Deploy the `Slot` record type, with fields `slotId`, `deviceName`,
   `platform`, `updatedAt`, `size` and `payload`, from the development to
   the production CloudKit schema in the CloudKit Console. Development builds
   create it on first save; production never does.

Push environments:

| File | push key | value |
| --- | --- | --- |
| `ios/Runner/RunnerCloudKit.entitlements` | `aps-environment` | `development`; App Store and TestFlight signing takes `production` from the distribution profile |
| `macos/Runner/DebugProfileCloudKit.entitlements` | `com.apple.developer.aps-environment` | `development` |
| `macos/Runner/ReleaseCloudKit.entitlements` | `com.apple.developer.aps-environment` | `production`, plus `com.apple.developer.icloud-container-environment` `Production`, which a Developer ID app sets itself |

Keep the `*CloudKit` macOS entitlements in sync with their plain
counterparts: they are full copies with the iCloud keys added.

iOS gets silent pushes through `remote-notification` in `UIBackgroundModes`
and registers for them only when opted in; no notification permission is
asked. macOS plugins have no push hook, so `macos/Runner/AppDelegate.swift`
forwards them to the plugin.

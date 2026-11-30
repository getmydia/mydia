# media_kit_libs_ios_video (HDR build)

A local replacement for `media_kit_libs_ios_video` 1.0.4, wired in through
`dependency_overrides` in `player/pubspec.yaml`. The pubspec keeps the upstream
name so the override resolves; only the directory name differs. The podspec is
named `media_kit_libs_ios_video.podspec` for the same reason (Flutter looks it
up by plugin name).

## Where the frameworks come from

`ios/Makefile` downloads `libmpv-xcframeworks_<tag>_ios-universal-video-hdr.tar.gz`
from a release of https://github.com/getmydia/libmpv-darwin-build, verifies its
sha256, unpacks it into `ios/Frameworks/` and runs media_kit's
`create_framework_symlinks.sh`. CocoaPods runs `make` when it evaluates the
podspec. `.cache/` and `Frameworks/` are git-ignored.

The `video-hdr` variant is mpv 0.42 + FFmpeg 8 with libplacebo (static shaderc),
MoltenVK linked directly, VideoToolbox libplacebo interop, and `context_moltenvk.m`
(`gpu-context=moltenvk`) for rendering into a `CAMetalLayer` via `--wid`. It
targets iOS 15.0+ (with EDR enabled at runtime on iOS 16.0+).

## Bumping the version

1. Tag and release a new build in `getmydia/libmpv-darwin-build`.
2. In `ios/Makefile`, update both `MPV_XCFRAMEWORKS_VERSION` and
   `MPV_XCFRAMEWORKS_SHA256SUM`.
3. Delete `ios/.cache` and `ios/Frameworks`, then `flutter clean` and rebuild.

## NOTICE

The app ships these Apache-2.0 components inside the libmpv build; their license
text is registered in the player's license page (`lib/main.dart`,
`assets/licenses/apache-2.0.txt`):

- MoltenVK
- shaderc
- SPIRV-Tools
- SPIRV-Cross

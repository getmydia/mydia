# media_kit_libs_windows_video (current libmpv)

A local replacement for `media_kit_libs_windows_video` 1.0.11, wired in through
`dependency_overrides` in `player/pubspec.yaml`. The pubspec keeps the upstream
name so the override resolves; only the directory name differs. The upstream
build ships mpv 0.36 (2023-09-24), which is too old for `gpu-next` HDR output on
d3d11.

## Where the library comes from

`windows/CMakeLists.txt` downloads `mpv-dev-x86_64-<date>-git-<sha>.7z` from a
release of https://github.com/shinchiro/mpv-winbuild-cmake, verifies its MD5
and SHA-256, and unpacks it into the build directory. The current pin is release `20261204`,
mpv v0.42.0-248-g97f1d5071 (client API 2.7), the plain `x86_64` build (not
`-v3`, which needs AVX2).

The archive layout matches the one upstream used: `include/mpv/*.h` and
`libmpv-2.dll`, so the extract and include-flattening steps are unchanged. The
ANGLE archive (used by media_kit_video's GL path) is untouched.

## Bumping the version

1. Pick a release of shinchiro/mpv-winbuild-cmake and its
   `mpv-dev-x86_64-<date>-git-<sha>.7z` asset.
2. Download the asset and hash it: `md5sum` and `sha256sum`.
3. In `windows/CMakeLists.txt` update `LIBMPV`, the release tag in `LIBMPV_URL`,
   `LIBMPV_MD5` and `LIBMPV_SHA256`. Both hashes must match or the build stops.
4. Delete the Windows build directory (`player/build/windows`) and rebuild; the
   old archive is kept in the build directory until a hash stops matching.
5. Run `integration_test/windows_libmpv_test.dart` on Windows.

## NOTICE

This build is GPL, not LGPL. shinchiro's `ffmpeg.cmake` configures FFmpeg with
`--enable-gpl --enable-version3`, so the combined `libmpv-2.dll` is distributed
under the GPL (version 3). mpv itself is built without `-Dgpl=true`, but the
statically linked FFmpeg decides the effective license. Distributing the
Windows player must follow GPLv3 terms for this library (source offer for the
build recipe at the release linked above). The macOS and iOS builds are separate.

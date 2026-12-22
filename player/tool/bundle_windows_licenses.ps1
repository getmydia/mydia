# Writes THIRD_PARTY_LICENSES.txt into the Flutter Windows release bundle.
#
# libmpv-2.dll is GPLv3 (its FFmpeg is built with --enable-gpl
# --enable-version3), so the bundle has to carry the license text and say where
# the corresponding source is. The source archive is hosted once per libmpv pin
# as a release of getmydia/media_kit_hdr.
#
# The pin is read from the archive the build downloaded, named by
# media_kit_hdr_libs_windows, so the notice always describes the DLL that ships
# and there is no second copy of the version to keep in step.
#
# Run this after `flutter build windows --release` and before packaging:
# installer.iss globs the Release directory. In GitHub Actions it also sets the
# step output `source_url`, which release.yml checks before publishing.
#
#   pwsh player/tool/bundle_windows_licenses.ps1

[CmdletBinding()]
param(
    [string]$BuildDir
)

$ErrorActionPreference = 'Stop'

$playerRoot = Split-Path -Parent $PSScriptRoot
if (-not $BuildDir) {
    $BuildDir = Join-Path $playerRoot 'build/windows/x64'
}
$releaseDir = Join-Path $BuildDir 'runner/Release'

if (-not (Test-Path -LiteralPath (Join-Path $releaseDir 'libmpv-2.dll'))) {
    throw "libmpv-2.dll not found in $releaseDir. Run 'flutter build windows --release' first."
}

# A build directory reused across a libmpv bump keeps the old archive too, and
# then nothing here says which one the DLL came from.
$archives = @(Get-ChildItem -LiteralPath $BuildDir -Filter 'mpv-dev-*.7z' -File)
if ($archives.Count -ne 1) {
    throw "Expected one mpv-dev-*.7z in $BuildDir, found $($archives.Count). Delete the build directory and rebuild."
}
$archive = $archives[0].Name
if ($archive -notmatch '^mpv-dev-x86_64-(\d{8})-git-([0-9a-f]+)\.7z$') {
    throw "Unrecognised libmpv archive name: $archive"
}
$date = $Matches[1]
$commit = $Matches[2]
$sourceUrl = "https://github.com/getmydia/media_kit_hdr/releases/download/libmpv-source-$date/libmpv-source-$date.tar.xz"

$notice = @"
Mydia Player for Windows: third-party licenses
==============================================

libmpv-2.dll
------------

Mydia Player plays media through libmpv-2.dll, which contains mpv, FFmpeg and
the libraries they use. The DLL is licensed under the GNU General Public
License, version 3, reproduced below. It comes with no warranty.

Build:   shinchiro/mpv-winbuild-cmake release $date
         ($archive)
mpv:     commit $commit

The complete corresponding source is available at no charge from:

  $sourceUrl

Licenses of the Dart and Flutter packages are in
data/flutter_assets/NOTICES.Z.


"@

$gpl = Get-Content -LiteralPath (Join-Path $playerRoot 'windows/licenses/GPL-3.0.txt') -Raw
$target = Join-Path $releaseDir 'THIRD_PARTY_LICENSES.txt'
Set-Content -LiteralPath $target -Value ($notice + $gpl) -Encoding utf8

if ($env:GITHUB_OUTPUT) {
    "source_url=$sourceUrl" | Out-File -FilePath $env:GITHUB_OUTPUT -Append -Encoding utf8
}
Write-Host "Wrote $target (source: $sourceUrl)"

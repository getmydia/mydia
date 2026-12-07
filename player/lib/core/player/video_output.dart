/// Which video output macOS, iOS 16+, Windows and eligible Linux playback
/// uses.
library;

import 'package:flutter/foundation.dart';

import 'package:media_kit_hdr/media_kit_hdr.dart' show HdrEligibility;

import 'ios_os_version_stub.dart'
    if (dart.library.io) 'ios_os_version_native.dart'
    as ios_os;

/// The minimum iOS major version supporting `CAMetalLayer` EDR and
/// `UIScreen.currentEDRHeadroom`.
const int minIosHdrMajorVersion = 16;

final _iosVersionPattern = RegExp(r'(\d+)\.\d+');

/// Extracts the major OS version from `Platform.operatingSystemVersion`
/// (e.g. `"Version 17.4.1 (Build 21E236)"` -> `17`), or null if unparseable.
int? parseIosMajorVersion(String osVersion) {
  final match = _iosVersionPattern.firstMatch(osVersion);
  final major = match?.group(1);
  return major == null ? null : int.tryParse(major);
}

/// The running host's iOS major version, or `null` when not on native iOS
/// or unparseable.
int? currentIosMajorVersion() => ios_os.currentIosMajorVersion();

/// Whether [platform] (with [iosMajorVersion] on iOS) supports the native
/// mpv gpu-next surface: macOS, iOS 16+, Windows and eligible Linux.
///
/// Treats a `null` [iosMajorVersion] on iOS as unknown (ineligible); callers
/// resolving the live host OS version should pass [currentIosMajorVersion].
/// Linux follows the plugin's probe, [linux], which also checks that the
/// bundled libmpv has the gpu-next render API the surface renders through.
bool supportsMpvSurface({
  required TargetPlatform platform,
  required bool isWeb,
  int? iosMajorVersion,
  HdrEligibility linux = HdrEligibility.unsupported,
}) {
  if (isWeb) return false;
  return switch (platform) {
    TargetPlatform.macOS => true,
    TargetPlatform.iOS => (iosMajorVersion ?? 0) >= minIosHdrMajorVersion,
    TargetPlatform.windows => true,
    TargetPlatform.linux => linux.eligible,
    _ => false,
  };
}

/// [texture] is media_kit's stock `Video` widget. [surface] is the mpv
/// gpu-next output (a platform view on Apple, a host window on Windows, a
/// Wayland subsurface on Linux) that can reach the display's HDR range.
enum VideoOutputPath { texture, surface }

/// Which output one playback uses, and whether a failure recorded for this
/// app version is why it is the texture.
typedef VideoOutputChoice = ({VideoOutputPath path, bool failedEarlier});

/// Decides the output for one playback.
///
/// The surface is used only on native macOS, iOS 16+, Windows or eligible
/// Linux, with the legacy escape hatch off, and unless the surface failed to
/// start on this very app version. A failure recorded by an older version is
/// ignored, so an update gets one more try.
VideoOutputPath chooseVideoOutputPath({
  required TargetPlatform platform,
  required bool isWeb,
  required bool legacyHatch,
  required String? failedVersion,
  required String appVersion,
  int? iosMajorVersion,
  HdrEligibility linux = HdrEligibility.unsupported,
}) {
  final eligible =
      supportsMpvSurface(
        platform: platform,
        isWeb: isWeb,
        iosMajorVersion: iosMajorVersion,
        linux: linux,
      ) &&
      !legacyHatch &&
      failedVersion != appVersion;
  return eligible ? VideoOutputPath.surface : VideoOutputPath.texture;
}

/// The running build's version through [read]
/// (`installedVersionReaderProvider`), or empty when it cannot be read.
///
/// Awaited rather than taken from `updateProvider`, whose version stays
/// empty until its own read lands: a playback started before then would
/// skip a failure recorded on this version, and could not record one.
Future<String> readInstalledVersion(Future<String> Function() read) async {
  try {
    return await read();
  } catch (e) {
    debugPrint('[VideoOutput] Could not read the app version: $e');
    return '';
  }
}

/// Reads the hatch and the recorded failure, then decides with
/// [chooseVideoOutputPath]. The one resolution the player screen and the
/// device profile share, so a capability claim and the output that renders
/// it cannot disagree.
///
/// Each read stands alone: one that throws counts as "no hatch" or "no
/// failure", as the screen always treated it, and does not hide the other.
Future<VideoOutputChoice> resolveVideoOutputChoice({
  required Future<bool> Function() readLegacyHatch,
  required Future<String?> Function() readFailedVersion,
  required String appVersion,
  TargetPlatform? platform,
  bool? isWeb,
  int? iosMajorVersion,
  HdrEligibility linux = HdrEligibility.unsupported,
}) async {
  final target = platform ?? defaultTargetPlatform;
  final web = isWeb ?? kIsWeb;
  final resolvedIosMajorVersion =
      iosMajorVersion ??
      (target == TargetPlatform.iOS && !web ? currentIosMajorVersion() : null);
  var legacy = false;
  String? failedVersion;
  try {
    legacy = await readLegacyHatch();
  } catch (e) {
    debugPrint('[VideoOutput] Could not read the legacy output setting: $e');
  }
  try {
    failedVersion = await readFailedVersion();
  } catch (e) {
    debugPrint('[VideoOutput] Could not read the surface failure marker: $e');
  }
  final path = chooseVideoOutputPath(
    platform: target,
    isWeb: web,
    legacyHatch: legacy,
    failedVersion: failedVersion,
    appVersion: appVersion,
    iosMajorVersion: resolvedIosMajorVersion,
    linux: linux,
  );
  return (
    path: path,
    failedEarlier:
        !legacy && failedVersion != null && failedVersion == appVersion,
  );
}

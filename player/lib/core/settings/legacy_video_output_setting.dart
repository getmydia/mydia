/// The device-level "use the legacy video output" escape hatch,
/// read when playback picks its output and written by the diagnostics screen.
library;

import 'package:flutter/foundation.dart';
import 'package:riverpod_annotation/riverpod_annotation.dart';

import '../cache/fetch_log.dart';
import '../player/device_profile.dart';
import '../player/device_profile_provider.dart';
import '../player/mpv_surface_channel.dart';
import '../player/video_output.dart';
import '../update/update_provider.dart';
import 'settings_providers.dart';

part 'legacy_video_output_setting.g.dart';

@riverpod
class LegacyVideoOutput extends _$LegacyVideoOutput {
  /// The viewer's choice in this provider's life. Wins over the stored
  /// value, so an initial read that started before [set] wrote cannot put
  /// the old value back.
  bool? _chosen;

  @override
  Future<bool> build() async {
    final stored = await ref
        .read(coreSettingsServiceProvider)
        .getLegacyVideoOutput();
    return _chosen ?? stored;
  }

  /// Publishes the new value before awaiting the write. A failed write
  /// leaves the choice in place for this session and is only logged.
  Future<void> set(bool enabled) async {
    _chosen = enabled;
    state = AsyncData(enabled);
    final settings = ref.read(coreSettingsServiceProvider);
    final readVersion = ref.read(installedVersionReaderProvider);
    final fetchLog = ref.read(fetchLogProvider);
    final eligibility = ref.read(surfaceEligibilityProvider.future);
    var persisted = true;
    try {
      await settings.setLegacyVideoOutput(enabled);
    } catch (e) {
      persisted = false;
      debugPrint('[LegacyVideoOutput] Could not persist: $e');
    }
    if (!persisted || _chosen != enabled) return;
    final linux = await eligibility;
    final choice = await resolveVideoOutputChoice(
      readLegacyHatch: () async => enabled,
      readFailedVersion: settings.getSurfaceFailedVersion,
      appVersion: await readInstalledVersion(readVersion),
      linux: linux,
    );
    if (_chosen != enabled) return;
    await syncSurfaceProfileHdrFormats(
      DeviceProfileHolder.instance,
      choice.path,
      fetchLog,
      gpuNextRenderer: linux.gpuNextRenderer,
    );
  }
}

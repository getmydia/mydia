/// The device-level switch for the volume and brightness swipes, read by the
/// player screen and written by the settings screen.
library;

import 'package:flutter/foundation.dart';
import 'package:riverpod_annotation/riverpod_annotation.dart';

import 'settings_providers.dart';

part 'swipe_gestures_setting.g.dart';

@riverpod
class SwipeGesturesEnabled extends _$SwipeGesturesEnabled {
  /// The choice made through [set], so a stored read that finishes after it
  /// cannot replace it.
  bool? _chosen;

  @override
  Future<bool> build() async {
    final stored = await ref
        .read(coreSettingsServiceProvider)
        .getSwipeGesturesEnabled();
    return _chosen ?? stored;
  }

  /// Publishes the value before the write, and only logs a failed one, for
  /// the same reasons as `StatsOverlayEnabled.set`.
  Future<void> set(bool enabled) async {
    _chosen = enabled;
    state = AsyncData(enabled);
    try {
      await ref
          .read(coreSettingsServiceProvider)
          .setSwipeGesturesEnabled(enabled);
    } catch (e) {
      debugPrint('[SwipeGesturesEnabled] Could not persist: $e');
    }
  }
}

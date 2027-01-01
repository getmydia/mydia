/// The device-level switch for the volume and brightness swipes, read by the
/// player screen and written by the settings screen.
library;

import 'package:flutter/foundation.dart';
import 'package:riverpod_annotation/riverpod_annotation.dart';

import 'settings_providers.dart';

part 'swipe_gestures_setting.g.dart';

@riverpod
class SwipeGesturesEnabled extends _$SwipeGesturesEnabled {
  @override
  Future<bool> build() =>
      ref.read(coreSettingsServiceProvider).getSwipeGesturesEnabled();

  /// Publishes the value before the write, and only logs a failed one, for
  /// the same reasons as `StatsOverlayEnabled.set`.
  Future<void> set(bool enabled) async {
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

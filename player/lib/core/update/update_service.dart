import 'dart:convert';

import 'package:flutter/foundation.dart' show debugPrint, kIsWeb;
import 'package:flutter_secure_storage/flutter_secure_storage.dart';

import '../../domain/models/available_update.dart';
import '../storage/secure_storage_options.dart';
import 'update_feed_client.dart';
import 'update_track.dart';
import 'version_comparator.dart';

/// Orchestrates update checking: rate-limiting, version comparison, and caching.
class UpdateService {
  static const _lastCheckKey = 'update_last_check_timestamp';
  static const _lastEntryKey = 'update_last_entry';
  static const _checkIntervalHours = 24;

  final UpdateFeedClient _client;
  static const _storage = FlutterSecureStorage(
    aOptions: kAndroidSecureStorageOptions,
    mOptions: kMacOsSecureStorageOptions,
  );

  UpdateService({UpdateFeedClient? client})
    : _client = client ?? UpdateFeedClient();

  /// Checks for an available update on [track], asking the feed at most once
  /// every 24 hours. In between, the last answer for [track] is used, so an
  /// update found on one launch is still offered on the next.
  ///
  /// Returns an [AppUpdate] when the feed's entry for this platform and track
  /// is newer than [currentVersion], null otherwise. Pass [force] to bypass
  /// the rate limit, which the manual check does.
  Future<AppUpdate?> checkForUpdate({
    required String currentVersion,
    required UpdateTrack track,
    bool force = false,
  }) async {
    if (kIsWeb) return null;

    final platform = UpdateFeedClient.platformSlug();
    if (platform == null) return null;

    var entry = !force && await _isRateLimited()
        ? await _lastEntry(track, platform)
        : null;
    if (entry == null) {
      entry = await _client.fetch(track: track, platform: platform);
      if (entry == null) {
        // Failed, or withdrawn: the client does not say which. Forgetting the
        // last answer suits both, since the next launch then asks again.
        await _storage.delete(key: _lastEntryKey);
        return null;
      }
      await _record(track, platform, entry);
    }

    if (VersionComparator.isNewer(currentVersion, entry.version)) {
      debugPrint(
        '[UpdateService] ${track.wireName} update available: ${entry.version} (current: $currentVersion)',
      );
      return entry.toAppUpdate();
    }

    debugPrint(
      '[UpdateService] No update needed (current: $currentVersion, ${track.wireName}: ${entry.version})',
    );
    return null;
  }

  Future<bool> _isRateLimited() async {
    final lastCheck = await _storage.read(key: _lastCheckKey);
    if (lastCheck == null) return false;

    final lastTimestamp = DateTime.tryParse(lastCheck);
    if (lastTimestamp == null) return false;

    final elapsed = DateTime.now().difference(lastTimestamp);
    return elapsed.inHours < _checkIntervalHours;
  }

  /// The feed's last answer, or null when there is none for [track] and
  /// [platform]. The platform changes when an AppImage and a tarball install
  /// share a profile.
  Future<FeedEntry?> _lastEntry(UpdateTrack track, String platform) async {
    final stored = await _storage.read(key: _lastEntryKey);
    if (stored == null) return null;
    try {
      final json = jsonDecode(stored);
      if (json is! Map ||
          json['track'] != track.wireName ||
          json['platform'] != platform) {
        return null;
      }
      return FeedEntry.fromJson(json['entry']);
    } on FormatException {
      return null;
    }
  }

  Future<void> _record(
    UpdateTrack track,
    String platform,
    FeedEntry entry,
  ) async {
    await _storage.write(
      key: _lastEntryKey,
      value: jsonEncode({
        'track': track.wireName,
        'platform': platform,
        'entry': entry.toJson(),
      }),
    );
    await _storage.write(
      key: _lastCheckKey,
      value: DateTime.now().toIso8601String(),
    );
  }
}

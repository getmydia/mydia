import 'dart:async';

import 'package:flutter/foundation.dart'
    show
        TargetPlatform,
        debugPrint,
        debugPrintStack,
        defaultTargetPlatform,
        kIsWeb,
        listEquals,
        visibleForTesting;
import 'package:flutter_riverpod/flutter_riverpod.dart';
import 'package:media_kit_hdr/media_kit_hdr.dart' show HdrEligibility;

import '../cache/fetch_log.dart';
import '../settings/settings_providers.dart';
import '../update/update_provider.dart';
import 'device_profile.dart';
import 'hdr_claims.dart';
import 'surface_eligibility.dart';
import 'surface_hdr_claims.dart';
import 'video_output.dart';

/// This device's decode-capability profile, probed once per app session and
/// held in memory for as long as the app runs.
///
/// A plain [DeviceProfileHolder], not a [FutureProvider]: the holder's
/// `profile` field is mutated in place once [detectDeviceProfile] resolves,
/// and mutating a field does not notify Riverpod, so nothing that reads this
/// provider ever rebuilds because the probe finished. That is deliberate.
/// `MydiaClient` (via `buildMydiaClient`) reads `profile` fresh on every
/// outgoing request instead, so:
///
/// - a request issued before the probe resolves carries no header, which
///   degrades to the server's no-profile behavior (correct, by design);
/// - a request issued after carries it, with no client rebuild, no orphaned
///   in-flight query, and no subscriptions WebSocket reconnect.
///
/// The alternative this replaced, a watched `FutureProvider<DeviceProfile>`
/// feeding the client provider, rebuilt the client the moment the probe
/// settled. Because the probe constructs and initializes a real native
/// player and is not fast, that meant the home screen's first queries on
/// every cold start went out with no header regardless, and then the client
/// was rebuilt out from under any request still in flight. Never persisted,
/// for the same staleness reason [DeviceProfile] itself gives: a stored
/// profile would survive an OS upgrade, a display swap, or a change in
/// hardware decode availability that the process holding it did not.
///
/// The no-header cold start above has a second-order effect worth spelling
/// out: the server's no-profile answer is `directPlaySupported: true` for
/// every file, and the cache watcher persists whatever a cold key's first
/// fetch returns along with a fetch-log entry, then serves that persisted
/// answer on every read within the freshness threshold. Because the probe
/// reliably loses that race, the persisted answer is the uniform-`true` one,
/// and it would keep being served as current until the freshness window
/// lapsed on its own, long after the real profile was available.
/// [applyDetectedProfile] closes that gap by clearing the fetch log the
/// moment the probe first resolves.
final deviceProfileHolderProvider = Provider<DeviceProfileHolder>((ref) {
  final holder = DeviceProfileHolder.instance;
  final fetchLog = ref.read(fetchLogProvider);
  // Not awaited: detectDeviceProfile never throws (every failure path
  // resolves to a fallback profile), and this provider's job is to hand back
  // the holder immediately, not to block on the probe. The eventual write is
  // a plain field mutation on an object nothing else observes reactively, so
  // there is no disposal race to guard against the way there is for a
  // Notifier's `state =`. applyDetectedProfile preserves that contract: its
  // own fetch-log clear is awaited inside this same continuation, never by
  // the provider body above.
  // macOS, iOS, Windows and Linux claim HDR from their output path, decided
  // the way the player screen decides it, and never through `watch`. Linux's
  // probe is [surfaceEligibilityProvider], the one the player screen asks, so
  // the claim and the output share it; off Linux it answers unsupported
  // without asking the plugin.
  // Taken here rather than after the probe's awaits, when
  // this provider's `ref` may already be gone.
  final linuxEligibility = ref.read(surfaceEligibilityProvider.future);
  Future<HdrEligibility> resolveLinuxEligibility() => linuxEligibility;
  Future<VideoOutputPath> resolveSurfaceOutputPath() async {
    final settings = ref.read(coreSettingsServiceProvider);
    final readVersion = ref.read(installedVersionReaderProvider);
    final eligibility = resolveLinuxEligibility();
    final choice = await resolveVideoOutputChoice(
      readLegacyHatch: settings.getLegacyVideoOutput,
      readFailedVersion: settings.getSurfaceFailedVersion,
      appVersion: await readInstalledVersion(readVersion),
      linux: await eligibility,
    );
    return choice.path;
  }

  unawaited(
    detectDeviceProfile(
      resolveSurfaceOutputPath: resolveSurfaceOutputPath,
      resolveLinuxEligibility: resolveLinuxEligibility,
    ).then((profile) async {
      final eligibility = await resolveLinuxEligibility();
      await applyDetectedProfile(
        holder,
        profile,
        fetchLog,
        gpuNextRenderer: eligibility.eligible,
      );
    }),
  );
  return holder;
});

/// Writes [profile] into [holder] and, only the first time [holder] goes
/// from having no profile to having one, clears [fetchLog].
///
/// Whole-log clear rather than [FetchLog.clearFamily] targeted at the
/// specific queries that select `directPlaySupported` or
/// `streamingCandidates`: that would require enumerating those query names
/// here and keeping the list in sync as queries change, and a name missed on
/// either side of that sync would silently keep serving the stale
/// universal-`true` answer forever, which is the exact defect this function
/// exists to close. A whole-log clear cannot miss a query by name. The cost
/// is bounded and one-time: at most one extra `networkOnly` fetch per active
/// query key, paid once per app session, right when the probe resolves, not
/// on every read thereafter. Only the fetch log's staleness bookkeeping
/// resets.
///
/// [wasUnset] is read before the write and is what makes this idempotent
/// without a separate "already cleared" flag: [DeviceProfileHolder.profile]
/// is documented as fixed for the rest of the session once set, so a second
/// call with the same holder finds it already non-null and does nothing.
///
/// A `clearAll()` failure is caught and logged rather than left to propagate:
/// this runs inside the same `.then` continuation `detectDeviceProfile` feeds
/// in [deviceProfileHolderProvider], and that function is documented as never
/// throwing for its callers. Letting a storage error escape here would break
/// that guarantee for a reason its callers have no reason to expect.
@visibleForTesting
Future<void> applyDetectedProfile(
  DeviceProfileHolder holder,
  DeviceProfile profile,
  FetchLog fetchLog, {
  TargetPlatform? platform,
  bool? isWeb,
  bool gpuNextRenderer = false,
  bool dolbyVisionVerified = linuxDolbyVisionVerified,
}) async {
  final wasUnset = holder.profile == null;
  final pendingPath = holder.pendingSurfaceOutputPath;
  holder.pendingSurfaceOutputPath = null;
  var resolvedProfile = profile;
  if (pendingPath != null && !(isWeb ?? kIsWeb)) {
    final target = platform ?? defaultTargetPlatform;
    final nextHdr = switch (target) {
      TargetPlatform.iOS => iosHdrFormats(pendingPath),
      TargetPlatform.macOS => macHdrFormats(pendingPath),
      TargetPlatform.windows => windowsHdrFormats(pendingPath),
      TargetPlatform.linux => linuxHdrFormats(
        pendingPath,
        gpuNextRenderer: gpuNextRenderer,
        dolbyVisionVerified: dolbyVisionVerified,
      ),
      _ => null,
    };
    if (nextHdr != null) {
      resolvedProfile = profile.copyWith(hdrFormats: nextHdr);
    }
  }
  holder.profile = resolvedProfile;
  if (!wasUnset) return;

  try {
    await fetchLog.clearAll();
  } catch (error, stackTrace) {
    debugPrint(
      'Failed to clear fetch log after device profile resolved: $error',
    );
    debugPrintStack(stackTrace: stackTrace);
  }
}

/// Updates [holder.profile]'s `hdrFormats` to match the active
/// surface-capable output [path] (macOS, iOS, Windows and Linux), and clears
/// [fetchLog] when the advertised HDR tokens change so cached
/// `directPlaySupported` / `streamingCandidates` answers are refreshed. Linux
/// also needs [gpuNextRenderer]: whether [surfaceEligibilityProvider] found
/// the surface eligible, which includes the gpu-next render API.
///
/// If called before the initial probe settles (`holder.profile == null`),
/// records [path] on `holder.pendingSurfaceOutputPath` so
/// [applyDetectedProfile] applies it as soon as the profile is assigned.
/// No-op on web, on platforms without a surface path, or when the HDR token
/// list is unchanged.
Future<void> syncSurfaceProfileHdrFormats(
  DeviceProfileHolder holder,
  VideoOutputPath path,
  FetchLog fetchLog, {
  TargetPlatform? platform,
  bool? isWeb,
  bool gpuNextRenderer = false,
}) async {
  if (isWeb ?? kIsWeb) return;
  final target = platform ?? defaultTargetPlatform;
  final nextHdr = switch (target) {
    TargetPlatform.iOS => iosHdrFormats(path),
    TargetPlatform.macOS => macHdrFormats(path),
    TargetPlatform.windows => windowsHdrFormats(path),
    TargetPlatform.linux => linuxHdrFormats(
      path,
      gpuNextRenderer: gpuNextRenderer,
    ),
    _ => null,
  };
  if (nextHdr == null) return;

  final profile = holder.profile;
  if (profile == null) {
    holder.pendingSurfaceOutputPath = path;
    return;
  }
  if (listEquals(profile.hdrFormats, nextHdr)) return;

  holder.profile = profile.copyWith(hdrFormats: nextHdr);
  try {
    await fetchLog.clearAll();
  } catch (error, stackTrace) {
    debugPrint(
      'Failed to clear fetch log after surface output path changed: $error',
    );
    debugPrintStack(stackTrace: stackTrace);
  }
}

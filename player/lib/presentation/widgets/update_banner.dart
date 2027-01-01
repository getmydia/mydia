import 'package:material_ui/material_ui.dart';
import 'package:flutter_riverpod/flutter_riverpod.dart';
import 'package:url_launcher/url_launcher.dart';

import '../../core/sources/current_source_status.dart';
import '../../core/compatibility/compatibility_provider.dart';
import '../../core/player/platform_features.dart';
import '../../core/theme/colors.dart';
import '../../core/update/install_environment.dart';
import '../../core/update/update_dismissal_provider.dart';
import '../../core/update/update_provider.dart';
import '../../l10n/l10n.dart';
import 'banner_button.dart';
import 'update_action.dart';

/// Whether the update banner has anything to say right now.
///
/// A pure function so every suppression rule is reachable without a widget
/// tree, and so the shell can mount the banner unconditionally.
@visibleForTesting
bool shouldShowUpdateBanner({
  required bool supported,
  required bool isMacOS,
  required String? availableVersion,
  required Set<String>? dismissedVersions,
  required bool compatibilityBannerShowing,
  required bool compatibilityUnresolved,
  required bool isOffline,
}) {
  // iOS, Android and web update through a store or the Mydia server. macOS
  // has Sparkle, which notifies natively and would double up.
  if (!supported || isMacOS) return false;
  if (availableVersion == null) return false;

  // Null means the dismissal box has not resolved yet. Treating that as
  // "nothing dismissed" would paint the banner on the first frame and yank it
  // away a moment later.
  if (dismissedVersions == null) return false;
  if (dismissedVersions.contains(availableVersion)) return false;

  // The compatibility banner names the server version that forced the issue,
  // which is more use than "a new version exists".
  if (compatibilityBannerShowing) return false;

  // The compatibility check has not resolved yet, so it is unknown whether it
  // is about to claim this slot. Unknown is not the same as "nothing to
  // say": showing here risks a flash that vanishes the instant the
  // compatibility check lands as player-behind. A check that resolved to an
  // error is not unresolved: it has nothing to say and must not suppress a
  // real update forever.
  if (compatibilityUnresolved) return false;

  // Nothing can be downloaded, and OfflineBanner already owns this slot.
  if (isOffline) return false;

  return true;
}

/// Announces an available player update at the top of the shell.
///
/// Renders nothing unless there is something actionable to say, so it sits
/// unconditionally in the shell next to [OfflineBanner] and
/// [CompatibilityBanner].
///
/// Mounting this is also what makes the update check run at all. `updateProvider`
/// is a lazy NotifierProvider whose `build()` starts the GitHub query, and
/// before this banner existed its only watchers were on the Settings screen.
class UpdateBanner extends ConsumerWidget {
  /// Overrides the platform-support check. Tests only, so the unsupported
  /// branch (unreachable in production: an available update already proves
  /// the backend that produced it runs on a supported platform, since
  /// createUpdateBackend never builds one anywhere else) stays exercisable.
  /// Mirrors [SettingsBadge.supportedOverride].
  final bool? supportedOverride;

  /// Opens the release notes. Tests only, so the Notes action can be observed
  /// without a url_launcher platform implementation.
  final UrlLauncher? launcher;

  /// Forwarded to [startUpdate], so a test is not at the mercy of whichever
  /// install environment the host running it happens to be.
  final InstallEnvironment? environmentOverride;

  const UpdateBanner({
    super.key,
    this.supportedOverride,
    this.launcher,
    this.environmentOverride,
  });

  @override
  Widget build(BuildContext context, WidgetRef ref) {
    final updateState = ref.watch(updateProvider);
    final update = updateState.availableUpdate;

    // `.value` and not `.valueOrNull`: riverpod 3.2.1 has no valueOrNull, and
    // `.value` returns null on AsyncError rather than rethrowing.
    final compatibilityAsync = ref.watch(compatibilityProvider);
    final compatibility = compatibilityAsync.value;
    // Null means loading OR error. Only the loading case is "unknown"; a
    // failed compatibility check must not suppress a real update
    // notification.
    final compatibilityUnresolved =
        compatibility == null && !compatibilityAsync.hasError;

    final visible = shouldShowUpdateBanner(
      // Not a synchronous UpdateHost.current() guess, which cannot tell a
      // sideloaded Android install from a Play one and used to hide this
      // banner on the one platform that most needs it. createUpdateBackend
      // never builds a backend anywhere self-update is unsupported, so
      // reaching this line with an update already proves the platform
      // qualifies; there is nothing left here to guess.
      supported: supportedOverride ?? true,
      isMacOS: PlatformFeatures.isMacOS,
      availableVersion: update?.version,
      dismissedVersions: ref.watch(updateDismissalProvider).value,
      compatibilityBannerShowing:
          compatibility != null &&
          compatibility.showBanner &&
          compatibility.verdict.isPlayerBehind,
      compatibilityUnresolved: compatibilityUnresolved,
      isOffline: isOffline(ref.watch(currentSourceStatusProvider)),
    );

    // The null check is redundant with `visible`, and present so the compiler
    // can promote `update` below.
    if (!visible || update == null) return const SizedBox.shrink();

    // shouldShowUpdateBanner already required availableVersion (== this same
    // update.version) to be non-null to reach here, but that check ran on a
    // local variable, not this getter, so the compiler cannot carry the
    // promotion across. Re-deriving it as a local both satisfies the type
    // checker and keeps a versionless FlatpakRemoteUpdate, which the check
    // above already excludes, from ever reaching a "null" literal below.
    final version = update.version;
    if (version == null) return const SizedBox.shrink();

    final errorMessage = context.l10n.updateErrorMessage(updateState);
    final failed = errorMessage != null;
    final color = failed ? AppColors.error : AppColors.info;

    return Container(
      width: double.infinity,
      padding: const EdgeInsets.symmetric(horizontal: 16, vertical: 10),
      decoration: BoxDecoration(
        color: color.withValues(alpha: 0.15),
        border: Border(
          bottom: BorderSide(color: color.withValues(alpha: 0.3), width: 1),
        ),
      ),
      child: SafeArea(
        bottom: false,
        child: Row(
          children: [
            Icon(Icons.system_update, size: 18, color: color),
            const SizedBox(width: 10),
            Expanded(
              child: Text(
                errorMessage ?? context.l10n.updateBannerAvailable(version),
                style: TextStyle(
                  fontSize: 13,
                  fontWeight: FontWeight.w500,
                  color: color,
                ),
              ),
            ),
            const SizedBox(width: 12),
            BannerButton(
              label: failed
                  ? context.l10n.commonRetry
                  : context.l10n.commonUpdate,
              color: color,
              isLoading: updateState.isApplying,
              onPressed: () => startUpdate(
                context,
                ref,
                environmentOverride: environmentOverride,
              ),
            ),
            const SizedBox(width: 8),
            BannerButton(
              label: context.l10n.updateBannerNotes,
              color: color,
              onPressed: () => _openReleaseNotes(update.releaseNotesUrl),
            ),
            const SizedBox(width: 4),
            IconButton(
              icon: const Icon(Icons.close, size: 16),
              color: color,
              visualDensity: VisualDensity.compact,
              tooltip: context.l10n.commonDismiss,
              onPressed: () =>
                  ref.read(updateDismissalProvider.notifier).dismiss(version),
            ),
          ],
        ),
      ),
    );
  }

  Future<void> _openReleaseNotes(String url) async {
    final uri = Uri.tryParse(url);
    if (uri == null) return;
    await (launcher ??
        (Uri u) => launchUrl(u, mode: LaunchMode.externalApplication))(uri);
  }
}

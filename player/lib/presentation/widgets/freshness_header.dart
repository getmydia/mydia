import 'package:material_ui/material_ui.dart';
import 'package:flutter_riverpod/flutter_riverpod.dart';
import 'package:go_router/go_router.dart';

import '../../core/sources/current_source_status.dart';
import '../../core/cache/freshness.dart';
import '../../core/cache/invalidation_target.dart';
import '../../core/cache/query_key.dart';
import '../../core/cache/watcher_registry.dart';
import '../../core/theme/colors.dart';
import '../../l10n/l10n.dart';

/// The space a screen must reserve above the header so it lands below
/// whatever is drawn over the top of its body, rather than behind it.
///
/// [appBarHeight] has three meaningful values, one per layout this app uses:
///
/// - **omitted or null**: nothing is drawn over the body's top edge, so no
///   inset at all. Desktop layouts inside `AppShell`, which have no app bar
///   of their own.
/// - **0**: only the status bar overlaps. Screens whose app bar is a
///   `SliverAppBar` inside the scroll view, since that scrolls with the
///   content instead of sitting above it.
/// - **a height**: the status bar plus a bar of that height. Screens with
///   `extendBodyBehindAppBar: true` and a real app bar; pass the bar's actual
///   height, which is not always `kToolbarHeight` (the library's app bar is
///   taller while its search row is expanded).
double freshnessTopInset(BuildContext context, {double? appBarHeight}) {
  if (appBarHeight == null) return 0;
  return MediaQuery.paddingOf(context).top + appBarHeight;
}

/// The location of the route this widget is built under, so a screen below a
/// pushed route reports its own source rather than the top route's. A context
/// outside any route (a shell widget) falls back to the router's current
/// location; no router at all gives null.
String? _ownLocation(BuildContext context) {
  try {
    return GoRouterState.of(context).uri.path;
  } on GoError {
    return GoRouter.maybeOf(context)?.routeInformationProvider.value.uri.path;
  }
}

/// Tells the user, at the top of a screen, whether what they are looking at is
/// being refreshed, is old, or failed to refresh.
///
/// Tier 1 is a 2px indeterminate line, shown whenever a fetch is running over
/// content that is already painted. Tier 2 is a banner, reserved for stale or
/// failed states so it stays rare and legible rather than becoming wallpaper.
class FreshnessHeader extends ConsumerWidget {
  const FreshnessHeader({
    super.key,
    required this.queryKeys,
    this.topInset = 0,
    this.onRefresh,
  });

  /// The keys whose combined state this header describes. Screens hosting two
  /// controllers (show detail plus season episodes) pass both.
  final List<QueryKey> queryKeys;

  final double topInset;

  /// What the banner's button does. Null refetches [queryKeys], which a list
  /// paged past its first page declines.
  final Future<void> Function()? onRefresh;

  @override
  Widget build(BuildContext context, WidgetRef ref) {
    // The shell's OfflineBanner reports the source of the current route, so
    // this header must read the same one. Outside a router, the active source.
    final location = _ownLocation(context);
    final offline = isOffline(
      ref.watch(
        location == null
            ? currentSourceStatusProvider
            : routeSourceStatusProvider(location),
      ),
    );
    // OfflineBanner already owns this message. Two stacked warning banners
    // saying overlapping things is how banners get ignored.
    if (offline) return const SizedBox.shrink();

    final registry = ref.watch(freshnessRegistryProvider);
    final freshness = Freshness.combine(
      queryKeys.map((key) => registry[key]).whereType<Freshness>(),
    );

    final fetchedAt = freshness.fetchedAt;
    // `hasData` rules out a cold-stale mount: an age gate that picked
    // `networkOnly` publishes a real (old) `fetchedAt` from the fetch log
    // together with `data == null`, well before anything is on screen. Without
    // this the banner would claim to be "showing" data over a shimmer, or
    // (on a failed cold fetch) over the error screen.
    final showBanner =
        fetchedAt != null &&
        freshness.hasData &&
        (freshness.refreshFailed ||
            (freshness.isStale && !freshness.isRefreshing));

    if (!freshness.isRefreshing && !showBanner) {
      return const SizedBox.shrink();
    }

    return Padding(
      padding: EdgeInsets.only(top: topInset),
      child: Column(
        mainAxisSize: MainAxisSize.min,
        children: [
          if (freshness.isRefreshing)
            const SizedBox(
              key: Key('freshness-inflight'),
              height: 2,
              child: LinearProgressIndicator(
                minHeight: 2,
                backgroundColor: Colors.transparent,
              ),
            ),
          if (showBanner)
            _FreshnessBanner(
              key: const Key('freshness-banner'),
              failed: freshness.refreshFailed,
              fetchedAt: fetchedAt,
              onAction: () =>
                  onRefresh?.call() ??
                  ref
                      .read(invalidatorProvider)
                      .invalidate(queryKeys.map((key) => key.target)),
            ),
        ],
      ),
    );
  }
}

/// Mirrors `OfflineBanner`: warning tint, leading icon, text, trailing action.
class _FreshnessBanner extends StatelessWidget {
  const _FreshnessBanner({
    super.key,
    required this.failed,
    required this.fetchedAt,
    required this.onAction,
  });

  final bool failed;
  final DateTime fetchedAt;
  final VoidCallback onAction;

  @override
  Widget build(BuildContext context) {
    final l10n = context.l10n;
    final relative = l10n.relativeTime(fetchedAt);
    final message = failed
        ? l10n.freshnessFailedBanner(relative)
        : l10n.freshnessStaleBanner(relative);

    return Container(
      width: double.infinity,
      padding: const EdgeInsets.symmetric(horizontal: 16, vertical: 10),
      decoration: BoxDecoration(
        color: AppColors.warning.withValues(alpha: 0.15),
        border: Border(
          bottom: BorderSide(
            color: AppColors.warning.withValues(alpha: 0.3),
            width: 1,
          ),
        ),
      ),
      child: Row(
        children: [
          Icon(
            failed ? Icons.cloud_off_rounded : Icons.history_rounded,
            size: 18,
            color: AppColors.warning,
          ),
          const SizedBox(width: 10),
          Expanded(
            child: Text(
              message,
              style: const TextStyle(
                fontSize: 13,
                fontWeight: FontWeight.w500,
                color: AppColors.warning,
              ),
            ),
          ),
          const SizedBox(width: 12),
          TextButton(
            key: const Key('freshness-action'),
            onPressed: onAction,
            style: TextButton.styleFrom(
              padding: const EdgeInsets.symmetric(horizontal: 12, vertical: 6),
              minimumSize: Size.zero,
              tapTargetSize: MaterialTapTargetSize.shrinkWrap,
              backgroundColor: AppColors.warning.withValues(alpha: 0.2),
              foregroundColor: AppColors.warning,
              shape: RoundedRectangleBorder(
                borderRadius: BorderRadius.circular(6),
              ),
            ),
            child: Text(
              failed ? l10n.commonRetry : l10n.commonRefresh,
              style: const TextStyle(fontSize: 12, fontWeight: FontWeight.w600),
            ),
          ),
        ],
      ),
    );
  }
}

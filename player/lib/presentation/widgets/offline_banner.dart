import 'package:material_ui/material_ui.dart';
import 'package:flutter_riverpod/flutter_riverpod.dart';

import '../../core/sources/connection/source_reconnector.dart';
import '../../core/sources/current_source_status.dart';
import '../../core/sources/sources_providers.dart';
import '../../core/theme/colors.dart';
import '../../l10n/l10n.dart';
import 'banner_button.dart';

/// Banner displayed at the top of the screen when the selected source cannot be reached.
///
/// Shows a message indicating offline status. Reconnecting is automatic
/// (see `SourceReconnector`); Retry only asks for a check now.
class OfflineBanner extends ConsumerStatefulWidget {
  const OfflineBanner({super.key, required this.location});

  /// The route the banner reports on; Retry reconnects that route's source.
  final String location;

  @override
  ConsumerState<OfflineBanner> createState() => _OfflineBannerState();
}

class _OfflineBannerState extends ConsumerState<OfflineBanner> {
  bool _isRetrying = false;

  Future<void> _retryConnection() async {
    setState(() => _isRetrying = true);

    try {
      // A check, not a rebuild: a rebuilt source starts at "connecting",
      // which lifts the banner until its first request fails again.
      final id = statusSourceIdFor(
        widget.location,
        active: ref.read(activeSourceIdProvider),
      );
      if (id != null) {
        await ref.read(sourceReconnectorProvider).retryNow(id);
      }
    } finally {
      if (mounted) {
        setState(() => _isRetrying = false);
      }
    }
  }

  @override
  Widget build(BuildContext context) {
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
      child: SafeArea(
        bottom: false,
        child: Row(
          children: [
            const Icon(
              Icons.cloud_off_rounded,
              size: 18,
              color: AppColors.warning,
            ),
            const SizedBox(width: 10),
            Expanded(
              child: Text(
                context.l10n.offlineBannerMessage,
                style: const TextStyle(
                  fontSize: 13,
                  fontWeight: FontWeight.w500,
                  color: AppColors.warning,
                ),
              ),
            ),
            const SizedBox(width: 12),
            BannerButton(
              label: context.l10n.commonRetry,
              color: AppColors.warning,
              isLoading: _isRetrying,
              onPressed: _retryConnection,
            ),
          ],
        ),
      ),
    );
  }
}

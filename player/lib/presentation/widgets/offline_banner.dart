import 'package:material_ui/material_ui.dart';
import 'package:flutter_riverpod/flutter_riverpod.dart';

import '../../core/sources/connection/source_reconnector.dart';
import '../../core/sources/current_source_status.dart';
import '../../core/sources/source.dart';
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
  SourceId? _retryingFor;
  int _retryToken = 0;

  Future<void> _retryConnection(SourceId? id) async {
    if (id == null) return;
    final token = ++_retryToken;
    setState(() => _retryingFor = id);

    try {
      // A check, not a rebuild: a rebuilt source starts at "connecting",
      // which lifts the banner until its first request fails again.
      await ref.read(sourceReconnectorProvider).retryNow(id);
    } finally {
      if (mounted && _retryToken == token) {
        setState(() => _retryingFor = null);
      }
    }
  }

  @override
  Widget build(BuildContext context) {
    final currentId = statusSourceIdFor(
      widget.location,
      active: ref.watch(activeSourceIdProvider),
    );
    final isFiles =
        currentId != null &&
        ref.watch(mediaSourceProvider(currentId))?.kind == SourceKind.files;
    final isRetrying = _retryingFor != null && _retryingFor == currentId;
    final message = isFiles
        ? context.l10n.offlineBannerFilesMessage
        : context.l10n.offlineBannerMessage;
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
                message,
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
              isLoading: isRetrying,
              onPressed: () => _retryConnection(currentId),
            ),
          ],
        ),
      ),
    );
  }
}

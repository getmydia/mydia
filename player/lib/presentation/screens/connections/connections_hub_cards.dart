/// The cards the Servers & devices hub is built from: a server, a linked
/// player, the add-a-server ghost and the ways to link another player.
library;

import 'package:liquid_glass_lens/liquid_glass_lens.dart';
import 'package:material_ui/material_ui.dart';

import '../../../core/sources/files/files_account.dart'
    show isS3AccountId, isSmbAccountId, kFilesLocalAccountId;
import '../../../core/sources/source.dart';
import '../../../core/theme/app_theme.dart';
import '../../../core/theme/palette.dart';
import '../../../l10n/l10n.dart';
import '../../widgets/focus_highlight.dart';
import 'connections_constellation_card.dart';
import 'connections_overview.dart';
import '../../widgets/controls/app_menu_button.dart';

const double _tileSize = 44;

/// The surface every hub card sits on: the settings cards' faux glass, with
/// a focus ring and an ink response when it leads somewhere.
class HubCardSurface extends StatelessWidget {
  const HubCardSurface({
    super.key,
    required this.child,
    this.onTap,
    this.padding = const EdgeInsets.all(14),
  });

  final Widget child;
  final VoidCallback? onTap;
  final EdgeInsets padding;

  @override
  Widget build(BuildContext context) {
    final radius = BorderRadius.circular(AppTheme.radiusCard);
    final surface = GlassSurface.faux(
      borderRadius: radius,
      fillColor: context.palette.surfaceVariant.withValues(alpha: 0.55),
      child: Material(
        type: MaterialType.transparency,
        child: InkWell(
          canRequestFocus: false,
          borderRadius: radius,
          onTap: onTap,
          child: Padding(padding: padding, child: child),
        ),
      ),
    );
    final tap = onTap;
    if (tap == null) return surface;
    return FocusHighlight(
      onActivate: tap,
      borderRadius: radius,
      child: surface,
    );
  }
}

/// A hub section's eyebrow title with an optional hint below and action at
/// the end.
class HubSectionHeader extends StatelessWidget {
  const HubSectionHeader({
    super.key,
    required this.title,
    this.hint,
    this.action,
  });

  final String title;
  final String? hint;
  final Widget? action;

  @override
  Widget build(BuildContext context) {
    final palette = context.palette;
    final hintText = hint;
    final trailing = action;
    return Padding(
      padding: const EdgeInsets.fromLTRB(4, 0, 0, 10),
      child: Row(
        children: [
          Expanded(
            child: Column(
              crossAxisAlignment: CrossAxisAlignment.start,
              children: [
                Text(
                  title,
                  style: TextStyle(
                    fontSize: 11,
                    fontWeight: FontWeight.w600,
                    letterSpacing: 1.2,
                    color: palette.textDisabled,
                  ),
                ),
                if (hintText != null) ...[
                  const SizedBox(height: 3),
                  Text(
                    hintText,
                    style: TextStyle(
                      fontSize: 12.5,
                      color: palette.textSecondary,
                    ),
                  ),
                ],
              ],
            ),
          ),
          ?trailing,
        ],
      ),
    );
  }
}

/// The kind's name, as the brand spells it.
String connectionKindName(SourceKind kind, AppLocalizations l10n) =>
    switch (kind) {
      SourceKind.mydia => 'Mydia',
      SourceKind.plex => 'Plex',
      SourceKind.jellyfin => 'Jellyfin',
      SourceKind.stash => 'Stash',
      SourceKind.files => l10n.sourcesAccountFiles,
    };

/// What a folder library is made of.
String _folderKindName(String accountId, AppLocalizations l10n) {
  if (accountId == kFilesLocalAccountId) return l10n.connectionsLocalFolders;
  if (isSmbAccountId(accountId)) return 'SMB';
  if (isS3AccountId(accountId)) return 'S3';
  return 'WebDAV';
}

/// [libraries] by name, for the middle of a sentence.
String sharedLibraryNames(
  List<SharedLibrary> libraries,
  AppLocalizations l10n,
) =>
    [for (final l in libraries) l.local ? l10n.connectionsLocalFolders : l.name]
        .join(', ');

/// A device platform's name, as its maker spells it.
String connectionPlatformName(String platform) =>
    switch (platform.toLowerCase()) {
      'android' => 'Android',
      'ios' => 'iOS',
      'macos' => 'macOS',
      'windows' => 'Windows',
      'linux' => 'Linux',
      'web' => 'Web',
      _ => platform,
    };

/// One saved account: monogram, name, kind and address, and its chips.
class HubServerCard extends StatelessWidget {
  const HubServerCard({
    super.key,
    required this.server,
    required this.direct,
    required this.onTap,
    this.linked = false,
  });

  final ConnectionServer server;

  /// This device reaches the server over a direct p2p path right now.
  final bool direct;

  /// Other players are linked, so a folder library says whether they see it.
  final bool linked;
  final VoidCallback onTap;

  @override
  Widget build(BuildContext context) {
    final l10n = context.l10n;
    final palette = context.palette;
    final kind = connectionKindName(server.kind, l10n);
    final detail =
        server.host ?? l10n.connectionsServerCount(server.serverCount);
    final statusText = switch (server.status) {
      ConnectionStatus.online when direct => l10n.connectionsChipDirect,
      ConnectionStatus.online => l10n.connectionsChipOnline,
      ConnectionStatus.offline => l10n.commonOffline,
      ConnectionStatus.needsSignIn => l10n.navSourceSignInAgain,
    };
    final statusColor = connectionStatusColor(server.status, palette);

    return HubCardSurface(
      onTap: onTap,
      child: Row(
        crossAxisAlignment: CrossAxisAlignment.start,
        children: [
          SizedBox.square(
            dimension: _tileSize,
            child: ServerMonogram(kind: server.kind),
          ),
          const SizedBox(width: 14),
          Expanded(
            child: Column(
              crossAxisAlignment: CrossAxisAlignment.start,
              children: [
                Text(
                  server.name,
                  maxLines: 1,
                  overflow: TextOverflow.ellipsis,
                  style: TextStyle(
                    fontSize: 15,
                    fontWeight: FontWeight.w600,
                    color: palette.textPrimary,
                  ),
                ),
                const SizedBox(height: 2),
                Text(
                  server.isFolders
                      ? _folderKindName(server.account.id, l10n)
                      : l10n.connectionsServerMeta(kind, detail),
                  maxLines: 1,
                  overflow: TextOverflow.ellipsis,
                  style: TextStyle(
                    fontSize: 12.5,
                    color: palette.textSecondary,
                  ),
                ),
                const SizedBox(height: 8),
                Wrap(
                  spacing: 6,
                  runSpacing: 6,
                  children: [
                    HubChip(label: statusText, dot: statusColor),
                    if (server.locked)
                      HubChip(
                        label: l10n.connectionsChipLocked,
                        icon: Icons.lock_outline_rounded,
                      ),
                    if (server.isFolders && linked)
                      HubChip(
                        label: server.isLent
                            ? l10n.connectionsChipShared
                            : l10n.connectionsChipNotShared,
                        icon: server.isLent
                            ? Icons.devices_rounded
                            : Icons.visibility_off_outlined,
                      ),
                    if (server.inAllServers)
                      HubChip(
                        label: l10n.connectionsChipInAll,
                        icon: Icons.layers_outlined,
                      ),
                  ],
                ),
              ],
            ),
          ),
          Padding(
            padding: const EdgeInsets.only(top: 12),
            child: Icon(
              Icons.chevron_right,
              size: 20,
              color: palette.textDisabled,
            ),
          ),
        ],
      ),
    );
  }
}

/// A small pill: a status dot or an icon, then a word or two.
class HubChip extends StatelessWidget {
  const HubChip({super.key, required this.label, this.dot, this.icon});

  final String label;
  final Color? dot;
  final IconData? icon;

  @override
  Widget build(BuildContext context) {
    final palette = context.palette;
    final dotColor = dot;
    final glyph = icon;
    return Container(
      padding: const EdgeInsets.symmetric(horizontal: 9, vertical: 4),
      decoration: BoxDecoration(
        color: palette.surfaceHigh.withValues(alpha: 0.7),
        borderRadius: BorderRadius.circular(999),
        border: Border.all(color: palette.border),
      ),
      child: Row(
        mainAxisSize: MainAxisSize.min,
        children: [
          if (dotColor != null) ...[
            Container(
              width: 7,
              height: 7,
              decoration: BoxDecoration(
                shape: BoxShape.circle,
                color: dotColor,
              ),
            ),
            const SizedBox(width: 6),
          ] else if (glyph != null) ...[
            Icon(glyph, size: 13, color: palette.textSecondary),
            const SizedBox(width: 5),
          ],
          // Shrinks rather than overflowing on a narrow phone at large text.
          Flexible(
            child: Text(
              label,
              maxLines: 1,
              overflow: TextOverflow.ellipsis,
              style: TextStyle(
                fontSize: 11.5,
                fontWeight: FontWeight.w500,
                color: palette.textSecondary,
              ),
            ),
          ),
        ],
      ),
    );
  }
}

/// An invitation to add a server, drawn among the server cards.
class HubAddServerGhost extends StatelessWidget {
  const HubAddServerGhost({
    super.key,
    required this.onTap,
    required this.label,
    this.detail,
  });

  final VoidCallback onTap;
  final String label;

  /// A quieter line under [label].
  final String? detail;

  @override
  Widget build(BuildContext context) {
    final palette = context.palette;
    final detailText = detail;
    return HubCardSurface(
      onTap: onTap,
      child: Row(
        children: [
          const SizedBox.square(
            dimension: _tileSize,
            child: GhostNode(circle: false),
          ),
          const SizedBox(width: 14),
          Expanded(
            child: Column(
              crossAxisAlignment: CrossAxisAlignment.start,
              children: [
                Text(
                  label,
                  style: TextStyle(
                    fontSize: 15,
                    fontWeight: FontWeight.w500,
                    color: palette.textSecondary,
                  ),
                ),
                if (detailText != null) ...[
                  const SizedBox(height: 2),
                  Text(
                    detailText,
                    style: TextStyle(
                      fontSize: 12.5,
                      color: palette.textSecondary,
                    ),
                  ),
                ],
              ],
            ),
          ),
        ],
      ),
    );
  }
}

/// One linked player: platform glyph, name, platform and last sync, the
/// libraries it shares, and a menu holding "Unlink player".
class HubDeviceCard extends StatelessWidget {
  const HubDeviceCard({
    super.key,
    required this.device,
    required this.onRemove,
  });

  final ConnectionDevice device;
  final VoidCallback onRemove;

  @override
  Widget build(BuildContext context) {
    final l10n = context.l10n;
    final palette = context.palette;
    final synced = device.lastSyncedAt;
    final platform = connectionPlatformName(device.platform);
    return HubCardSurface(
      padding: const EdgeInsets.fromLTRB(14, 12, 4, 14),
      child: Column(
        crossAxisAlignment: CrossAxisAlignment.start,
        children: [
          Row(
            children: [
              Container(
                width: 38,
                height: 38,
                decoration: BoxDecoration(
                  shape: BoxShape.circle,
                  color: palette.surfaceHigh,
                  border: Border.all(
                    color: palette.primary.withValues(alpha: 0.45),
                  ),
                ),
                child: Icon(
                  connectionPlatformIcon(device.platform),
                  size: 18,
                  color: palette.textSecondary,
                ),
              ),
              const Spacer(),
              AppMenuButton<String>(
                key: Key('connections-device-menu-${device.nodeId}'),
                icon: Icon(
                  Icons.more_vert,
                  size: 20,
                  color: palette.textDisabled,
                ),
                onSelected: (_) => onRemove(),
                entries: (_) => [
                  AppMenuItem(
                    key: Key('remove-peer-${device.nodeId}'),
                    value: 'remove',
                    label: l10n.playersRemoveButton,
                    icon: Icons.link_off_rounded,
                    destructive: true,
                  ),
                ],
              ),
            ],
          ),
          const SizedBox(height: 10),
          Padding(
            padding: const EdgeInsets.only(right: 10),
            child: Text(
              device.name,
              maxLines: 1,
              overflow: TextOverflow.ellipsis,
              style: TextStyle(
                fontSize: 14.5,
                fontWeight: FontWeight.w600,
                color: palette.textPrimary,
              ),
            ),
          ),
          const SizedBox(height: 2),
          Padding(
            padding: const EdgeInsets.only(right: 10),
            child: Text(
              synced == null
                  ? platform
                  : l10n.connectionsDeviceMeta(
                      platform,
                      l10n.relativeTime(synced),
                    ),
              maxLines: 2,
              overflow: TextOverflow.ellipsis,
              style: TextStyle(fontSize: 12, color: palette.textSecondary),
            ),
          ),
          if (device.sharedLibraries.isNotEmpty) ...[
            const SizedBox(height: 6),
            Padding(
              padding: const EdgeInsets.only(right: 10),
              child: Text(
                l10n.connectionsPlayerShares(
                  sharedLibraryNames(device.sharedLibraries, l10n),
                ),
                maxLines: 3,
                overflow: TextOverflow.ellipsis,
                style: TextStyle(fontSize: 12, color: palette.textSecondary),
              ),
            ),
          ],
        ],
      ),
    );
  }
}

/// "Link another Mydia Player" as one quiet row, for a viewer whose media all
/// comes from servers and so has little to gain. A tap opens [HubPairCta].
class HubPairRow extends StatelessWidget {
  const HubPairRow({super.key, required this.onTap});

  final VoidCallback onTap;

  @override
  Widget build(BuildContext context) {
    final l10n = context.l10n;
    final palette = context.palette;
    return HubCardSurface(
      onTap: onTap,
      child: Row(
        children: [
          Icon(Icons.devices_rounded, size: 19, color: palette.textSecondary),
          const SizedBox(width: 12),
          Expanded(
            child: Column(
              crossAxisAlignment: CrossAxisAlignment.start,
              children: [
                Text(
                  l10n.connectionsLinkCta,
                  style: TextStyle(
                    fontSize: 14.5,
                    fontWeight: FontWeight.w500,
                    color: palette.textPrimary,
                  ),
                ),
                const SizedBox(height: 2),
                Text(
                  l10n.connectionsLinkCtaShortBody,
                  style: TextStyle(
                    fontSize: 12.5,
                    color: palette.textSecondary,
                  ),
                ),
              ],
            ),
          ),
          Icon(Icons.expand_more, size: 20, color: palette.textDisabled),
        ],
      ),
    );
  }
}

/// "Link another Mydia Player", with the two ways in.
class HubPairCta extends StatelessWidget {
  const HubPairCta({
    super.key,
    required this.onShowCode,
    required this.onEnterCode,
    this.autofocus = false,
  });

  final VoidCallback onShowCode;
  final VoidCallback onEnterCode;

  /// Take focus on appearing, when the card replaced the focused [HubPairRow].
  final bool autofocus;

  @override
  Widget build(BuildContext context) {
    final l10n = context.l10n;
    final palette = context.palette;
    return HubCardSurface(
      padding: const EdgeInsets.all(16),
      child: Column(
        crossAxisAlignment: CrossAxisAlignment.start,
        children: [
          Row(
            children: [
              Container(
                width: 38,
                height: 38,
                decoration: BoxDecoration(
                  shape: BoxShape.circle,
                  color: palette.primary.withValues(alpha: 0.14),
                ),
                child: Icon(
                  Icons.devices_rounded,
                  size: 19,
                  color: palette.primary,
                ),
              ),
              const SizedBox(width: 12),
              Expanded(
                child: Column(
                  crossAxisAlignment: CrossAxisAlignment.start,
                  children: [
                    Text(
                      l10n.connectionsLinkCta,
                      style: TextStyle(
                        fontSize: 15,
                        fontWeight: FontWeight.w600,
                        color: palette.textPrimary,
                      ),
                    ),
                    const SizedBox(height: 2),
                    Text(
                      l10n.connectionsLinkCtaBody,
                      style: TextStyle(
                        fontSize: 12.5,
                        color: palette.textSecondary,
                      ),
                    ),
                  ],
                ),
              ),
            ],
          ),
          const SizedBox(height: 14),
          Wrap(
            spacing: 8,
            runSpacing: 8,
            children: [
              FilledButton.icon(
                key: const Key('connections-show-code'),
                autofocus: autofocus,
                icon: const Icon(Icons.qr_code_2_rounded, size: 18),
                label: Text(l10n.connectionsShowCode),
                onPressed: onShowCode,
              ),
              OutlinedButton.icon(
                key: const Key('connections-enter-code'),
                icon: const Icon(Icons.qr_code_scanner_rounded, size: 18),
                label: Text(l10n.connectionsEnterCode),
                onPressed: onEnterCode,
              ),
            ],
          ),
        ],
      ),
    );
  }
}

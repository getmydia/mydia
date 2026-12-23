import 'dart:async';

import 'package:material_ui/material_ui.dart';
import 'package:flutter_riverpod/flutter_riverpod.dart';

import '../../core/cast/cast_backend.dart';
import '../../core/cast/cast_capabilities.dart';
import '../../core/cast/cast_providers.dart';
import '../../core/cast/mydia_cast_backend.dart' show sourceIdsOfCastDevice;
import '../../core/remote/ambient_dismissals.dart';
import '../../core/sources/source.dart' show SourceKind;
import '../../core/sources/sources_providers.dart';
import '../../core/theme/colors.dart';
import '../../core/theme/palette.dart';
import '../../domain/models/cast_device.dart';
import '../../l10n/l10n.dart';
import 'local_network_settings_button.dart';
import 'osd_dialog.dart';

/// Shows a dialog to pick a cast receiver.
///
/// Returns the selected device, or null if cancelled.
///
/// Opening it also brings back every "Playing on X" banner the user hid:
/// the picker is where other players are, so it is the place to ask for them
/// again. `CastButton` draws a dot while one is hidden.
Future<CastDevice?> showCastDevicePicker(BuildContext context) {
  ProviderScope.containerOf(
    context,
    listen: false,
  ).read(ambientDismissalsProvider.notifier).clear();
  return showDialog<CastDevice>(
    context: context,
    builder: (context) => const CastDevicePickerDialog(),
  );
}

class CastDevicePickerDialog extends ConsumerWidget {
  /// Test seam: lets widget tests drive every async state directly.
  final AsyncValue<List<CastDevice>>? debugDevicesOverride;

  /// Test seam: forces the local-network settings affordance on or off. A
  /// `flutter test` host is never macOS or iOS as far as [PlatformFeatures]
  /// is concerned, so the Apple branch is unreachable without this.
  final bool? debugSettingsAvailableOverride;

  const CastDevicePickerDialog({
    super.key,
    this.debugDevicesOverride,
    this.debugSettingsAvailableOverride,
  });

  @override
  Widget build(BuildContext context, WidgetRef ref) {
    final AsyncValue<List<CastDevice>> devicesAsync =
        debugDevicesOverride ?? ref.watch(castDiscoveryProvider);
    final capabilities = ref.watch(castCapabilitiesProvider);
    // The chosen device, not merely the session device: a device picked while
    // browsing has no session behind it yet, and leaving it unmarked here
    // contradicted the toolbar icon.
    final chosenDevice = ref.watch(castDisplayDeviceProvider);
    final connection = ref.watch(castConnectionProvider);
    final connected =
        connection == CastConnection.connectedIdle ||
        connection == CastConnection.casting;

    return OsdDialog(
      title: Row(
        children: [
          const Icon(Icons.cast, size: 24),
          const SizedBox(width: 12),
          Text(context.l10n.castPickerTitle),
        ],
      ),
      content: Material(
        type: MaterialType.transparency,
        child: SizedBox(
          width: double.maxFinite,
          child: devicesAsync.when(
            data: (devices) => _DeviceList(
              devices: devices,
              capabilities: capabilities,
              currentDeviceId: chosenDevice?.id,
              connected: connected,
            ),
            // Same widget as the empty-data case: the discovery stream emits
            // nothing at all until the first device answers, so a distinct
            // "loading" spinner here is what left a network with no receivers
            // spinning forever with no terminal state.
            loading: () => _DeviceList(
              devices: const [],
              capabilities: capabilities,
              currentDeviceId: chosenDevice?.id,
              connected: connected,
            ),
            error: (error, _) => _DiscoveryError(
              error: error,
              settingsAvailable: debugSettingsAvailableOverride,
            ),
          ),
        ),
      ),
      actions: [
        TextButton(
          onPressed: () => Navigator.of(context).pop(),
          child: Text(context.l10n.commonClose),
        ),
      ],
    );
  }
}

class _DeviceList extends StatefulWidget {
  final List<CastDevice> devices;
  final CastCapabilities capabilities;
  final String? currentDeviceId;

  /// Whether the app actually holds a connection to [currentDeviceId], as
  /// opposed to merely having it chosen.
  final bool connected;

  /// How long an empty list keeps showing a spinner before admitting it found
  /// nothing. Matches `CastBackend.startDiscovery`'s default sweep timeout —
  /// past it the spinner is a lie, because nothing more is coming.
  static const searchTimeout = Duration(seconds: 10);

  const _DeviceList({
    required this.devices,
    required this.capabilities,
    required this.currentDeviceId,
    required this.connected,
  });

  @override
  State<_DeviceList> createState() => _DeviceListState();
}

class _DeviceListState extends State<_DeviceList> {
  Timer? _timeout;
  bool _searchExpired = false;

  @override
  void initState() {
    super.initState();
    if (widget.devices.isEmpty) {
      _startTimeout();
    }
  }

  @override
  void didUpdateWidget(_DeviceList oldWidget) {
    super.didUpdateWidget(oldWidget);
    if (widget.devices.isNotEmpty) {
      _timeout?.cancel();
      _timeout = null;
    }
  }

  void _startTimeout() {
    _timeout = Timer(_DeviceList.searchTimeout, () {
      if (mounted) setState(() => _searchExpired = true);
    });
  }

  @override
  void dispose() {
    _timeout?.cancel();
    super.dispose();
  }

  @override
  Widget build(BuildContext context) {
    final palette = context.palette;
    final devices = widget.devices;
    final capabilities = widget.capabilities;
    final currentDeviceId = widget.currentDeviceId;
    final connected = widget.connected;

    if (devices.isEmpty) {
      if (_searchExpired) {
        return Column(
          key: const Key('cast-picker-empty'),
          mainAxisSize: MainAxisSize.min,
          children: [
            Icon(Icons.tv_off, size: 48, color: palette.textSecondary),
            const SizedBox(height: 16),
            Text(
              context.l10n.castPickerEmptyTitle,
              style: Theme.of(context).textTheme.titleMedium,
              textAlign: TextAlign.center,
            ),
            const SizedBox(height: 8),
            Text(
              context.l10n.castPickerEmptyHint,
              textAlign: TextAlign.center,
              style: TextStyle(color: palette.textSecondary),
            ),
          ],
        );
      }

      return Column(
        key: const Key('cast-picker-searching'),
        mainAxisSize: MainAxisSize.min,
        children: [
          Icon(Icons.search, size: 48, color: palette.textSecondary),
          const SizedBox(height: 16),
          Text(
            context.l10n.castPickerSearching,
            style: TextStyle(color: palette.textSecondary),
          ),
          const SizedBox(height: 16),
          const CircularProgressIndicator(),
        ],
      );
    }

    final chromecast = devices
        .where((d) => d.protocol == CastProtocolKind.chromecast)
        .toList();
    final dlna = devices
        .where((d) => d.protocol == CastProtocolKind.dlna)
        .toList();
    final mydia = devices
        .where((d) => d.protocol == CastProtocolKind.mydia)
        .toList();

    return ListView(
      shrinkWrap: true,
      children: [
        if (capabilities.chromecast && chromecast.isNotEmpty)
          _ProtocolGroup(
            key: const Key('cast-group-chromecast'),
            label: 'Chromecast', // l10n-ignore: product name
            devices: chromecast,
            currentDeviceId: currentDeviceId,
            connected: connected,
          ),
        if (capabilities.dlna && dlna.isNotEmpty)
          _ProtocolGroup(
            key: const Key('cast-group-dlna'),
            label: 'DLNA / UPnP', // l10n-ignore: protocol name
            devices: dlna,
            currentDeviceId: currentDeviceId,
            connected: connected,
          ),
        // Not gated on `capabilities`: a Mydia target is reached over the
        // p2p host, not the platform's local-network entitlement, so it
        // belongs in the list on every build that found one — including web,
        // which reports no Chromecast/DLNA capability at all.
        if (mydia.isNotEmpty)
          _ProtocolGroup(
            key: const Key('cast-group-mydia'),
            label: context.l10n.castPickerGroupMydia,
            devices: mydia,
            currentDeviceId: currentDeviceId,
            connected: connected,
          ),
      ],
    );
  }
}

class _ProtocolGroup extends ConsumerWidget {
  final String label;
  final List<CastDevice> devices;
  final String? currentDeviceId;
  final bool connected;

  const _ProtocolGroup({
    super.key,
    required this.label,
    required this.devices,
    required this.currentDeviceId,
    required this.connected,
  });

  @override
  Widget build(BuildContext context, WidgetRef ref) {
    final palette = context.palette;
    final sources = ref.watch(sourcesProvider);
    final manyMydia =
        sources.where((s) => s.account.kind == SourceKind.mydia).length > 1;
    return Column(
      crossAxisAlignment: CrossAxisAlignment.start,
      mainAxisSize: MainAxisSize.min,
      children: [
        Padding(
          padding: const EdgeInsets.symmetric(horizontal: 16, vertical: 8),
          child: Text(
            label,
            style: Theme.of(context).textTheme.labelSmall
                ?.copyWith(color: palette.textSecondary),
          ),
        ),
        ...devices.map((device) {
          final isChosen = currentDeviceId == device.id;
          // The check mark and the `cast_connected` glyph both mean "this app
          // owns that receiver". A chosen device the app has not connected to
          // gets the accent colour but neither of those.
          final isConnected = isChosen && connected;
          // Mydia targets have no `model`; the discovery probe fetches what
          // they are playing instead (see `MydiaCastBackend`), which is what
          // makes this list read like Spotify's rather than a bare name.
          // `nowPlayingTitle` is only populated when the probe's follow-up
          // `GetState` actually confirmed the target playing. When that
          // follow-up fails or times out — the target answered `Hello` (it
          // is reachable, so it stays listed) but never confirmed a state —
          // `statusUnavailable` says so, and gets its own copy rather than
          // being folded into "Nothing playing": that fallback is only
          // honest for idle/paused targets whose state we actually know.
          final subtitle = device.protocol == CastProtocolKind.mydia
              ? (device.metadata['nowPlayingTitle'] ??
                    (device.metadata['statusUnavailable'] == 'true'
                        ? context.l10n.castPickerStatusUnavailable
                        : context.l10n.castPickerNothingPlaying))
              : device.model;
          // The Mydia servers that list this device, by their own names.
          // Only worth saying when there is more than one to tell apart.
          final listing = sourceIdsOfCastDevice(device);
          final servers = [
            if (manyMydia || listing.length > 1)
              for (final id in listing)
                for (final source in sources)
                  if (source.id == id) source.displayName,
          ];
          return ListTile(
            key: Key('cast-device-${device.id}'),
            leading: Icon(
              isConnected ? Icons.cast_connected : Icons.cast,
              color: isChosen ? palette.primaryOnOsd : palette.textSecondary,
            ),
            title: Text(device.name),
            subtitle: servers.isEmpty
                ? (subtitle != null ? Text(subtitle) : null)
                : Column(
                    crossAxisAlignment: CrossAxisAlignment.start,
                    children: [
                      if (subtitle != null) Text(subtitle),
                      Text(servers.join(', ')),
                    ],
                  ),
            trailing: isConnected
                ? Icon(Icons.check, color: palette.primaryOnOsd)
                : null,
            onTap: () => Navigator.of(context).pop(device),
          );
        }),
      ],
    );
  }
}

class _DiscoveryError extends StatelessWidget {
  final Object error;

  final bool? settingsAvailable;

  const _DiscoveryError({required this.error, this.settingsAvailable});

  @override
  Widget build(BuildContext context) {
    final palette = context.palette;
    final denied =
        error is CastBackendException &&
        (error as CastBackendException).kind == CastFailureKind.discoveryDenied;

    if (denied) {
      return Column(
        key: const Key('cast-picker-permission-denied'),
        mainAxisSize: MainAxisSize.min,
        children: [
          const Icon(Icons.wifi_off, size: 48, color: AppColors.error),
          const SizedBox(height: 16),
          Text(
            context.l10n.castPickerPermissionTitle,
            style: Theme.of(context).textTheme.titleMedium,
            textAlign: TextAlign.center,
          ),
          const SizedBox(height: 8),
          Text(
            context.l10n.castPickerPermissionHint,
            textAlign: TextAlign.center,
            style: TextStyle(color: palette.textSecondary),
          ),
          const SizedBox(height: 8),
          LocalNetworkSettingsButton(available: settingsAvailable),
        ],
      );
    }

    return Column(
      key: const Key('cast-picker-error'),
      mainAxisSize: MainAxisSize.min,
      children: [
        const Icon(Icons.error_outline, size: 48, color: AppColors.error),
        const SizedBox(height: 16),
        Text(
          context.l10n.castPickerErrorTitle,
          style: Theme.of(context).textTheme.titleMedium,
        ),
        const SizedBox(height: 8),
        Text(
          error.toString(),
          style: Theme.of(context).textTheme.bodySmall,
          textAlign: TextAlign.center,
        ),
      ],
    );
  }
}

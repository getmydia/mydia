import 'dart:async';

import 'package:flutter/foundation.dart';
import 'package:liquid_glass_lens/liquid_glass_lens.dart';
import 'package:material_ui/material_ui.dart';
import 'package:flutter_riverpod/flutter_riverpod.dart';
import 'package:mobile_scanner/mobile_scanner.dart';
import 'package:qr_flutter/qr_flutter.dart';

import '../../../core/backup/backup_providers.dart'
    show backupControllerProvider, backupSyncServiceProvider, CloudStoreHint;
import '../../../core/p2p/peer_sync_records.dart';
import '../../../core/p2p/peer_sync_service.dart';
import '../../../core/sources/sources_providers.dart' show isWebProvider;
import '../../../core/theme/palette.dart';
import '../../../l10n/l10n.dart';
import '../../widgets/toast/toaster.dart';
import '../backup/store_picker.dart' show backupStoreName;
import 'connections_hub_cards.dart' show sharedLibraryNames;
import 'connections_overview.dart' show SharedLibrary;

/// Which half of pairing the sheet opens on.
enum PairSheetMode {
  /// Show this device's pairing code and QR code for another device to use.
  show,

  /// Type the code another device shows, or scan its QR code.
  enter,
}

/// Window width below which the sheet rises from the bottom instead of
/// opening as a dialog.
const double _compactWidth = 600;

/// Opens the pair device sheet: a bottom sheet on compact widths, otherwise a
/// dialog around the same content.
///
/// [sharesHere] is what this device will lend once linked, named before the
/// viewer commits.
///
/// [onOpenBackup] is the action of the one-time "now backed up with your
/// group" notice a join can raise: it shows Backup.
Future<void> showPairDeviceSheet(
  BuildContext context, {
  required PairSheetMode mode,
  List<SharedLibrary> sharesHere = const [],
  VoidCallback? onOpenBackup,
}) {
  final sheet = PairDeviceSheet(
    mode: mode,
    sharesHere: sharesHere,
    onOpenBackup: onOpenBackup,
  );
  if (MediaQuery.sizeOf(context).width < _compactWidth) {
    return showGlassSheet<void>(
      context: context,
      isScrollControlled: true,
      builder: (_) => sheet,
    );
  }
  return showDialog<void>(
    context: context,
    builder: (_) => GlassDialog(content: SizedBox(width: 420, child: sheet)),
  );
}

/// What failed, kept as a value and worded in `build` so the text follows the
/// language.
enum _PairingFailure { offer, pairing }

/// Whether `mobile_scanner` can scan on this platform: Android, iOS and
/// macOS. The web build cannot open the scanner and the Windows and Linux
/// ones have no camera plugin for it.
bool get qrScanSupported =>
    !kIsWeb &&
    const {
      TargetPlatform.android,
      TargetPlatform.iOS,
      TargetPlatform.macOS,
    }.contains(defaultTargetPlatform);

/// The offer's payload (address and claim code) as a QR code, which another
/// device scans to pair. Black on white whatever the theme, which scanners
/// need.
class PairingQrCode extends StatelessWidget {
  const PairingQrCode({super.key, required this.data});

  final String data;

  @override
  Widget build(BuildContext context) => QrImageView(
    data: data,
    size: 160,
    backgroundColor: Colors.white,
    eyeStyle: const QrEyeStyle(color: Colors.black),
    dataModuleStyle: const QrDataModuleStyle(color: Colors.black),
  );
}

class PairDeviceSheet extends ConsumerStatefulWidget {
  const PairDeviceSheet({
    super.key,
    required this.mode,
    this.sharesHere = const [],
    this.onOpenBackup,
  });

  final PairSheetMode mode;
  final List<SharedLibrary> sharesHere;
  final VoidCallback? onOpenBackup;

  @override
  ConsumerState<PairDeviceSheet> createState() => _PairDeviceSheetState();
}

class _PairDeviceSheetState extends ConsumerState<PairDeviceSheet> {
  final _codeController = TextEditingController();
  // Held so `dispose` can cancel the offer without touching `ref`.
  late final PeerSyncService _service;
  StreamSubscription<PeerMember>? _pairedSub;
  StreamSubscription<void>? _stateSub;
  bool _isLoading = false;
  _PairingFailure? _failure;

  /// Set once the pairing is announced, so a host-side [onPeerPaired] and
  /// a joiner's own success cannot both toast.
  bool _announced = false;

  @override
  void initState() {
    super.initState();
    _service = ref.read(peerSyncServiceProvider);
    // Fires only on the side that showed the code.
    _pairedSub = _service.onPeerPaired.listen(
      (peer) => _announcePaired(peer.deviceName),
    );
    _stateSub = _service.onStateChanged.listen((_) {
      if (mounted) setState(() {});
    });
    if (widget.mode == PairSheetMode.show) {
      unawaited(_handleStartOffer());
    }
  }

  @override
  void dispose() {
    _pairedSub?.cancel();
    _stateSub?.cancel();
    _codeController.dispose();
    if (_service.activeOffer != null) {
      unawaited(_service.cancelPairingOffer());
    }
    super.dispose();
  }

  /// Toasts the pairing and closes the sheet. [deviceName] is null when the
  /// other device is not in the roster yet.
  void _announcePaired(String? deviceName) {
    if (!mounted || _announced) return;
    _announced = true;
    final l10n = context.l10n;
    showToast(
      context,
      deviceName == null || deviceName.isEmpty
          ? l10n.playersLinkedUnnamedToast
          : l10n.playersLinkedToast(deviceName),
    );
    // The scanner sheet may be on top; only close this sheet's own route.
    if (ModalRoute.of(context)?.isCurrent == true) {
      Navigator.of(context).maybePop();
    }
  }

  /// The joining side hears no [onPeerPaired]: name the newest other member
  /// of the group it just joined.
  void _announceJoined({CloudStoreHint? hintBefore}) {
    if (!mounted) return;
    if (_announceBackupJoined()) return;
    if (_announceStoreHint(hintBefore)) return;
    final newest = ref
        .read(peerGroupRosterProvider)
        .activeMembers()
        .fold<PeerMember?>(
          null,
          (latest, m) =>
              latest == null || m.updatedAt > latest.updatedAt ? m : latest,
        );
    _announcePaired(newest?.deviceName);
  }

  /// When the join also put this device in the group's cloud backup, says
  /// so (one toast replaces the other, and this one implies the pairing),
  /// with an action to Backup, and marks the notice seen. The banner
  /// in Backup covers a toast that never showed.
  bool _announceBackupJoined() {
    if (ref.read(isWebProvider)) return false;
    final backup = ref.read(backupSyncServiceProvider);
    if (!backup.showJoinedNotice || _announced) return false;
    _announced = true;
    final l10n = context.l10n;
    final open = widget.onOpenBackup;
    showToast(
      context,
      l10n.backupJoinedLinkedNotice,
      kind: ToastKind.success,
      action: open == null
          ? null
          : ToastAction(label: l10n.backupJoinedNoticeOpen, onPressed: open),
    );
    backup.acknowledgeJoinedNotice();
    if (ModalRoute.of(context)?.isCurrent == true) {
      Navigator.of(context).maybePop();
    }
    return true;
  }

  /// The cloud store hint as it stands, null on the web.
  CloudStoreHint? _storeHint() => ref.read(isWebProvider)
      ? null
      : ref.read(backupControllerProvider).storeHint.value;

  /// When the join brought a cloud store hint (the group backs up to iCloud
  /// or Google Drive, which this device must sign in to), says where, with
  /// an action to Backup. The hint stays there until answered.
  bool _announceStoreHint(CloudStoreHint? before) {
    final hint = _storeHint();
    if (hint == null || hint == before || _announced) return false;
    _announced = true;
    final l10n = context.l10n;
    final open = widget.onOpenBackup;
    showToast(
      context,
      l10n.backupStoreHint(backupStoreName(l10n, hint.kind)),
      kind: ToastKind.success,
      action: open == null
          ? null
          : ToastAction(label: l10n.backupJoinedNoticeOpen, onPressed: open),
    );
    if (ModalRoute.of(context)?.isCurrent == true) {
      Navigator.of(context).maybePop();
    }
    return true;
  }

  String _formatCode(String raw) {
    final clean = raw.replaceAll(RegExp(r'[^A-Za-z0-9]'), '').toUpperCase();
    if (clean.length > 3) {
      return '${clean.substring(0, 3)}-${clean.substring(3)}';
    }
    return clean;
  }

  Future<void> _handleStartOffer() async {
    setState(() {
      _isLoading = true;
      _failure = null;
    });
    try {
      final offer = await _service.startPairingOffer();
      // Closed while the offer was pending: `dispose` saw no offer to
      // cancel, so withdraw this one, unless a newer one has replaced it.
      if (!mounted && identical(_service.activeOffer, offer)) {
        unawaited(_service.cancelPairingOffer());
      }
    } catch (e) {
      debugPrint('[PairDeviceSheet] Could not start an offer: $e');
      if (mounted) setState(() => _failure = _PairingFailure.offer);
    } finally {
      if (mounted) setState(() => _isLoading = false);
    }
  }

  Future<void> _handleSubmitCode() async {
    final cleanCode = _codeController.text
        .trim()
        .replaceAll(RegExp(r'[^A-Za-z0-9]'), '')
        .toUpperCase();
    if (cleanCode.isEmpty) return;

    setState(() {
      _isLoading = true;
      _failure = null;
    });
    try {
      final hint = _storeHint();
      await _service.pairWithCode(cleanCode);
      // The viewer may have left while pairing was pending; a disposed
      // controller must not be notified.
      if (mounted) _codeController.clear();
      _announceJoined(hintBefore: hint);
    } catch (e) {
      if (mounted) setState(() => _failure = _PairingFailure.pairing);
    } finally {
      if (mounted) setState(() => _isLoading = false);
    }
  }

  Future<void> _handleScanQr() async {
    if (!qrScanSupported) return;
    var detected = false;
    await showGlassSheet<void>(
      context: context,
      isScrollControlled: true,
      builder: (bottomSheetContext) => Scaffold(
        appBar: AppBar(
          title: Text(context.l10n.pairedDevicesScanQrButton),
          leading: IconButton(
            icon: const Icon(Icons.close),
            onPressed: () => Navigator.of(bottomSheetContext).pop(),
          ),
        ),
        body: MobileScanner(
          onDetect: (capture) {
            if (detected) return;
            final barcode = capture.barcodes.firstOrNull;
            if (barcode?.rawValue != null) {
              detected = true;
              Navigator.of(bottomSheetContext).pop();
              _pairWithQr(barcode!.rawValue!);
            }
          },
        ),
      ),
    );
  }

  Future<void> _pairWithQr(String qrJson) async {
    if (!mounted) return;
    setState(() {
      _isLoading = true;
      _failure = null;
    });
    try {
      final hint = _storeHint();
      await _service.pairWithQr(qrJson);
      _announceJoined(hintBefore: hint);
    } catch (e) {
      if (mounted) setState(() => _failure = _PairingFailure.pairing);
    } finally {
      if (mounted) setState(() => _isLoading = false);
    }
  }

  @override
  Widget build(BuildContext context) {
    final l10n = context.l10n;
    final theme = Theme.of(context);
    final offer = _service.activeOffer;

    return SafeArea(
      child: SingleChildScrollView(
        padding: EdgeInsets.fromLTRB(
          16,
          16,
          16,
          16 + MediaQuery.viewInsetsOf(context).bottom,
        ),
        child: Column(
          mainAxisSize: MainAxisSize.min,
          crossAxisAlignment: CrossAxisAlignment.stretch,
          children: [
            // Says what linking shares before the viewer commits to it, and
            // which button the other side needs: a code alone reads as
            // casting or adding a server.
            Text(
              l10n.connectionsLinkCta,
              key: const Key('pair-sheet-title'),
              style: theme.textTheme.titleLarge,
            ),
            const SizedBox(height: 12),
            _LinkExplainer(sharesHere: widget.sharesHere),
            const SizedBox(height: 16),
            Text(
              widget.mode == PairSheetMode.show
                  ? l10n.playersShowSteps
                  : l10n.playersEnterSteps,
              key: const Key('pair-sheet-steps'),
              style: theme.textTheme.bodyMedium,
            ),
            const SizedBox(height: 16),
            if (_failure != null) ...[
              Container(
                key: const Key('pair-failure-banner'),
                padding: const EdgeInsets.all(12),
                decoration: BoxDecoration(
                  color: theme.colorScheme.errorContainer,
                  borderRadius: BorderRadius.circular(8),
                ),
                child: Text(switch (_failure!) {
                  _PairingFailure.offer => l10n.playersCodeFailed,
                  _PairingFailure.pairing => l10n.playersLinkFailed,
                }, style: TextStyle(color: theme.colorScheme.onErrorContainer)),
              ),
              const SizedBox(height: 16),
            ],
            if (widget.mode == PairSheetMode.show)
              ..._offerSection(context, offer)
            else
              ..._enterSection(context),
          ],
        ),
      ),
    );
  }

  List<Widget> _offerSection(BuildContext context, ActivePairingOffer? offer) {
    final l10n = context.l10n;
    final theme = Theme.of(context);
    if (offer == null) {
      return [
        if (_isLoading)
          const Padding(
            padding: EdgeInsets.symmetric(vertical: 24),
            child: Center(child: CircularProgressIndicator()),
          )
        else
          FilledButton.icon(
            key: const Key('pair-show-code-button'),
            icon: const Icon(Icons.share),
            label: Text(l10n.playersGetCodeButton),
            onPressed: _handleStartOffer,
          ),
      ];
    }
    return [
      Text(
        offer.publishedToRelay
            ? l10n.pairedDevicesActiveOfferInstructions
            : l10n.playersQrOnlyInstructions,
        style: theme.textTheme.bodyMedium,
        textAlign: TextAlign.center,
      ),
      // A code the relay does not hold cannot be looked up, so it is shown
      // only when it was published.
      if (offer.publishedToRelay) ...[
        const SizedBox(height: 12),
        SelectableText(
          key: const Key('pair-active-code'),
          _formatCode(offer.code),
          textAlign: TextAlign.center,
          style: theme.textTheme.headlineMedium?.copyWith(
            fontWeight: FontWeight.bold,
            letterSpacing: 2,
          ),
        ),
      ],
      const SizedBox(height: 12),
      Center(
        child: Container(
          key: const Key('pair-active-qr'),
          padding: const EdgeInsets.all(12),
          decoration: BoxDecoration(
            color: Colors.white,
            borderRadius: BorderRadius.circular(8),
          ),
          child: PairingQrCode(
            key: const Key('pair-active-qr-image'),
            data: offer.qrJson,
          ),
        ),
      ),
      const SizedBox(height: 12),
      OutlinedButton.icon(
        key: const Key('pair-cancel-offer-button'),
        icon: const Icon(Icons.close),
        label: Text(l10n.pairedDevicesCancelOfferButton),
        // Closing the sheet cancels the offer in `dispose`.
        onPressed: () => Navigator.of(context).maybePop(),
      ),
    ];
  }

  List<Widget> _enterSection(BuildContext context) {
    final l10n = context.l10n;
    return [
      Row(
        children: [
          Expanded(
            child: TextField(
              key: const Key('pair-code-input'),
              controller: _codeController,
              autofocus: true,
              decoration: InputDecoration(
                labelText: l10n.playersCodeLabel,
                border: const OutlineInputBorder(),
                contentPadding: const EdgeInsets.symmetric(
                  horizontal: 12,
                  vertical: 8,
                ),
              ),
              textCapitalization: TextCapitalization.characters,
              onSubmitted: (_) => _isLoading ? null : _handleSubmitCode(),
            ),
          ),
          const SizedBox(width: 8),
          FilledButton(
            key: const Key('pair-submit-code-button'),
            onPressed: _isLoading ? null : _handleSubmitCode,
            child: Text(l10n.playersLinkButton),
          ),
        ],
      ),
      const SizedBox(height: 8),
      Text(
        l10n.playersEnterNote,
        key: const Key('pair-enter-note'),
        style: Theme.of(context).textTheme.bodySmall,
      ),
      if (qrScanSupported) ...[
        const SizedBox(height: 8),
        OutlinedButton.icon(
          key: const Key('pair-scan-qr-button'),
          icon: const Icon(Icons.qr_code_scanner),
          label: Text(l10n.pairedDevicesScanQrButton),
          onPressed: _isLoading ? null : _handleScanQr,
        ),
      ],
    ];
  }
}

/// What linking shares, point by point, and which of this device's libraries
/// the other players will see.
class _LinkExplainer extends StatelessWidget {
  const _LinkExplainer({required this.sharesHere});

  final List<SharedLibrary> sharesHere;

  @override
  Widget build(BuildContext context) {
    final l10n = context.l10n;
    final palette = context.palette;
    Widget point(IconData icon, String text, {Key? key, bool strong = false}) =>
        Padding(
          padding: const EdgeInsets.only(bottom: 8),
          child: Row(
            crossAxisAlignment: CrossAxisAlignment.start,
            children: [
              Icon(icon, size: 18, color: palette.primary),
              const SizedBox(width: 10),
              Expanded(
                child: Text(
                  text,
                  key: key,
                  style: TextStyle(
                    fontSize: 13,
                    fontWeight: strong ? FontWeight.w600 : FontWeight.w400,
                    color: strong ? palette.textPrimary : palette.textSecondary,
                  ),
                ),
              ),
            ],
          ),
        );
    return Column(
      key: const Key('pair-explainer'),
      crossAxisAlignment: CrossAxisAlignment.stretch,
      children: [
        point(Icons.folder_shared_outlined, l10n.playersLinkExplainsShare),
        point(Icons.sync_rounded, l10n.playersLinkExplainsProgress),
        point(Icons.settings_remote_outlined, l10n.playersLinkExplainsControl),
        if (sharesHere.isNotEmpty)
          point(
            Icons.info_outline_rounded,
            l10n.playersLinkSharesHere(sharedLibraryNames(sharesHere, l10n)),
            key: const Key('pair-shares-here'),
            strong: true,
          ),
      ],
    );
  }
}

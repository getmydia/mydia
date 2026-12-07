import 'package:flutter/foundation.dart';
import 'package:material_ui/material_ui.dart';
import 'package:flutter/services.dart';
import 'package:flutter_riverpod/flutter_riverpod.dart';
import 'package:media_kit_hdr/media_kit_hdr.dart' show HdrEligibility;

import '../../../core/connection/connection_summary.dart';
import '../../../core/crash_reporting/crash_reporter_provider.dart';
import '../../../core/layout/window_chrome_inset.dart';
import '../../../core/p2p/p2p_service.dart';
import '../../../core/player/fullscreen/fullscreen_report.dart';
import '../../../core/player/fullscreen/fullscreen_report_signal.dart';
import '../../../core/player/surface_eligibility.dart';
import '../../../core/player/video_output.dart';
import '../../../core/settings/legacy_video_output_setting.dart';
import '../../../core/settings/settings_providers.dart';
import '../../../core/sources/mydia/source_link.dart';
import '../../../core/sources/sources_providers.dart'
    show activeSourceIdProvider;
import '../../../core/theme/palette.dart';
import '../../../core/update/update_provider.dart';
import '../../../l10n/l10n.dart';
import '../../widgets/connection_tone_color.dart';
import '../../widgets/toast/toaster.dart';
import '../../widgets/window_chrome/window_title_row.dart';
import 'widgets/diagnostics_sharing_section.dart';
import 'widgets/settings_row.dart';
import 'widgets/settings_section.dart';

/// Internals, and what this device shares with the developers.
///
/// The transport, peer and playback sections used to sit inline on the
/// settings screen, where a relay URL and a peer count read as things you
/// could act on. They stay read-only; the copy button exists so a bug report
/// can carry the whole picture without a screenshot. The sharing section at
/// the top is the one place the crash and log choices live.
///
/// The Playback section is here for the same reason and answers a question the
/// device itself cannot otherwise be asked: on iOS Safari the fullscreen button
/// can be present and do nothing, and every explanation for that used to be a
/// `debugPrint` reachable only from a Mac with Web Inspector attached.
class DiagnosticsScreen extends StatelessWidget {
  const DiagnosticsScreen({super.key, @visibleForTesting this.iosMajorVersion});

  @visibleForTesting
  final int? iosMajorVersion;

  @override
  Widget build(BuildContext context) {
    // A full-window route (pushed outside the shell), and so the sole owner
    // of the title-bar band here: the body has to sit under `removeBand`, or
    // the ambient `MediaQuery.padding.top` still carries the band on top of
    // the app bar's own reserved height.
    return WindowChromeInsets.removeBand(
      child: Builder(
        builder: (context) => Scaffold(
          appBar: WindowTitleBar(
            height: WindowTitleRow.heightOf(context),
            leading: const BackButton(),
            title: Text(
              context.l10n.settingsDiagnostics,
              style: Theme.of(context).textTheme.titleLarge,
            ),
            // Read-only diagnostics, nothing to cast to from here. Kept as
            // close to the old plain `AppBar` look as the row allows: a flat
            // fill in the theme's app-bar colour, since that AppBar had no
            // transparency or blur of its own.
            showCast: false,
            decorate: (row) => ColoredBox(
              color:
                  Theme.of(context).appBarTheme.backgroundColor ??
                  context.palette.background,
              child: row,
            ),
          ),
          body: DiagnosticsBody(iosMajorVersion: iosMajorVersion),
        ),
      ),
    );
  }
}

/// The diagnostics sections without a `Scaffold`: the mobile screen and the
/// desktop settings dialog both host it.
class DiagnosticsBody extends ConsumerWidget {
  const DiagnosticsBody({
    super.key,
    this.padding = const EdgeInsets.fromLTRB(16, 16, 16, 32),
    @visibleForTesting this.iosMajorVersion,
  });

  final EdgeInsets padding;

  @visibleForTesting
  final int? iosMajorVersion;

  @override
  Widget build(BuildContext context, WidgetRef ref) {
    final activeId = ref.watch(activeSourceIdProvider);
    final isP2P =
        activeId != null &&
        (ref.watch(sourceViaP2pProvider(activeId)).value ?? false);
    final status = ref.watch(p2pStatusNotifierProvider);
    final version = ref.watch(updateProvider).currentVersion;

    final summary = ConnectionSummary.from(
      isP2P: isP2P,
      type: status.peerConnectionType,
      isInitialized: status.isInitialized,
    );
    final l10n = context.l10n;

    return ListView(
      padding: padding,
      children: [
        // Hidden where nothing would be sent: web builds, and the inert
        // reporter whole-app tests run with. See CrashReporter.isAvailable.
        if (ref.watch(crashReporterProvider).isAvailable) ...[
          const DiagnosticsSharingSection(),
          const SizedBox(height: 18),
        ],
        SettingsSection(
          label: l10n.settingsDiagnosticsTransport,
          children: [
            SettingsRow.action(
              title: l10n.connectionLabel(summary),
              subtitle: l10n.connectionDetail(summary),
              trailing: _Dot(color: connectionToneColor(summary.tone)),
            ),
            SettingsRow.action(
              title: l10n.settingsDiagnosticsRelay,
              trailing: _Value(
                status.isRelayConnected
                    ? l10n.settingsDiagnosticsConnected
                    : l10n.settingsDiagnosticsNotConnected,
              ),
            ),
            if (status.relayUrl != null)
              SettingsRow.action(
                title: l10n.settingsDiagnosticsRelayServer,
                subtitle: status.relayUrl,
              ),
          ],
        ),
        const SizedBox(height: 18),
        SettingsSection(
          label: l10n.settingsDiagnosticsPeers,
          children: [
            SettingsRow.action(
              title: l10n.settingsDiagnosticsConnectedPeers,
              trailing: _Value(
                status.connectedPeersCount == 0
                    ? l10n.settingsDiagnosticsNoPeers
                    : '${status.connectedPeersCount}',
              ),
            ),
          ],
        ),
        if (status.nodeAddr != null) ...[
          const SizedBox(height: 18),
          SettingsSection(
            label: l10n.settingsDiagnosticsIdentity,
            children: [
              SettingsRow.action(
                title: l10n.settingsDiagnosticsNodeAddress,
                subtitle: status.nodeAddr,
              ),
            ],
          ),
        ],
        const SizedBox(height: 18),
        ValueListenableBuilder<FullscreenReport?>(
          valueListenable: fullscreenReport,
          builder: (context, report, _) => _PlaybackSection(
            report: report,
            appVersion: version,
            iosMajorVersion: iosMajorVersion,
          ),
        ),
        const SizedBox(height: 24),
        FilledButton.icon(
          key: const Key('copy-diagnostics'),
          onPressed: () => _copy(context, summary, status, version),
          icon: const Icon(Icons.copy, size: 18),
          label: Text(l10n.settingsDiagnosticsCopy),
        ),
      ],
    );
  }

  Future<void> _copy(
    BuildContext context,
    ConnectionSummary summary,
    P2pStatus status,
    String version,
  ) async {
    // Stays English: the report is pasted into bug reports for the
    // developers, not read on screen.
    final english = lookupAppLocalizations(const Locale('en'));
    final report = [
      'Mydia Player $version',
      'Transport: ${english.connectionLabel(summary)}',
      'Detail: ${english.connectionDetail(summary)}',
      'Relay: ${status.isRelayConnected ? 'connected' : 'not connected'}',
      if (status.relayUrl != null) 'Relay server: ${status.relayUrl}',
      'Peers: ${status.connectedPeersCount}',
      if (status.nodeAddr != null) 'Node address: ${status.nodeAddr}',
      ...fullscreenReportLines(fullscreenReport.value),
    ].join('\n');

    await Clipboard.setData(ClipboardData(text: report));

    if (!context.mounted) return;
    showToast(
      context,
      context.l10n.settingsDiagnosticsCopied,
      kind: ToastKind.success,
    );
  }
}

/// The fullscreen readout, or a line saying nothing has played yet.
///
/// Read-only like everything else on this screen. It exists to be looked at
/// once, on a device whose console is unreachable, and copied.
class _PlaybackSection extends ConsumerWidget {
  const _PlaybackSection({
    required this.report,
    required this.appVersion,
    this.iosMajorVersion,
  });

  final FullscreenReport? report;
  final String appVersion;
  final int? iosMajorVersion;

  @override
  Widget build(BuildContext context, WidgetRef ref) {
    final report = this.report;
    final l10n = context.l10n;
    final resolvedIosMajorVersion =
        iosMajorVersion ??
        (defaultTargetPlatform == TargetPlatform.iOS && !kIsWeb
            ? currentIosMajorVersion()
            : null);
    // HdrEligibility.unsupported off Linux, without asking the plugin.
    final linux =
        ref.watch(surfaceEligibilityProvider).value ??
        HdrEligibility.unsupported;
    final showSurfaceOutput = supportsMpvSurface(
      platform: defaultTargetPlatform,
      isWeb: kIsWeb,
      iosMajorVersion: resolvedIosMajorVersion,
      linux: linux,
    );
    return SettingsSection(
      label: l10n.settingsPlayback,
      children: [
        if (showSurfaceOutput)
          ..._videoOutputRows(
            context,
            ref,
            iosMajorVersion: resolvedIosMajorVersion,
            linux: linux,
          ),
        if (report == null)
          SettingsRow.action(
            title: l10n.settingsDiagnosticsFullscreen,
            subtitle: l10n.settingsDiagnosticsNothingPlayed,
          )
        else
          for (final (label, value) in report.rows)
            // `trailing` sits unconstrained beside the expanded title column,
            // so a browser's rejection text laid out there overflows the row
            // on a phone. The subtitle is inside that column and wraps.
            if (label == FullscreenReport.lastFailureLabel)
              SettingsRow.action(title: label, subtitle: value)
            else
              SettingsRow.action(title: label, trailing: _Value(value)),
      ],
    );
  }
}

extension on _PlaybackSection {
  /// The legacy-output switch and the line saying which output the next
  /// playback is set to use. A playback that fell back to the texture only
  /// for itself (a slow start) records nothing, so this line still names
  /// gpu-next for it.
  ///
  /// The switch is disabled until its value loads, and the output line waits
  /// for both reads: a guess shown meanwhile, or left up after a failed
  /// read, would report an output playback is not using.
  List<Widget> _videoOutputRows(
    BuildContext context,
    WidgetRef ref, {
    int? iosMajorVersion,
    HdrEligibility linux = HdrEligibility.unsupported,
  }) {
    final l10n = context.l10n;
    final legacyRead = ref.watch(legacyVideoOutputProvider);
    final failedRead = ref.watch(_surfaceFailedVersionProvider);
    final legacy = legacyRead.hasValue ? legacyRead.requireValue : null;
    final failedVersion = failedRead.value;
    // A recorded failure counts only against the running version, which
    // `updateProvider` publishes after its own read: until then the marker
    // cannot be compared, and the line would guess.
    final bothRead =
        legacy != null &&
        failedRead.hasValue &&
        (failedVersion == null || appVersion.isNotEmpty);
    final output = switch (chooseVideoOutputPath(
      platform: defaultTargetPlatform,
      isWeb: kIsWeb,
      legacyHatch: legacy ?? false,
      failedVersion: failedVersion,
      appVersion: appVersion,
      iosMajorVersion: iosMajorVersion,
      linux: linux,
    )) {
      VideoOutputPath.surface => 'gpu-next',
      VideoOutputPath.texture => 'texture',
    };
    return [
      SettingsRow.toggle(
        key: const Key('legacy-video-output'),
        title: l10n.settingsDiagnosticsLegacyVideoOutput,
        subtitle: l10n.settingsDiagnosticsLegacyVideoOutputHint,
        value: legacy ?? false,
        onChanged: legacy == null
            ? null
            : (v) => ref.read(legacyVideoOutputProvider.notifier).set(v),
      ),
      if (bothRead)
        SettingsRow.action(
          key: const Key('video-output-status'),
          title: failedVersion == appVersion
              ? l10n.settingsDiagnosticsVideoOutputFallback(output)
              : l10n.settingsDiagnosticsVideoOutput(output),
        ),
    ];
  }
}

// Auto-dispose, so opening Diagnostics re-reads a failure the player
// recorded since the last visit.
final _surfaceFailedVersionProvider = FutureProvider.autoDispose<String?>(
  (ref) => ref.read(coreSettingsServiceProvider).getSurfaceFailedVersion(),
);

class _Dot extends StatelessWidget {
  const _Dot({required this.color});

  final Color color;

  @override
  Widget build(BuildContext context) {
    return Container(
      width: 10,
      height: 10,
      decoration: BoxDecoration(shape: BoxShape.circle, color: color),
    );
  }
}

class _Value extends StatelessWidget {
  const _Value(this.value);

  final String value;

  @override
  Widget build(BuildContext context) {
    return Text(
      value,
      style: TextStyle(fontSize: 13.5, color: context.palette.textSecondary),
    );
  }
}

import 'package:material_ui/material_ui.dart';
import 'package:flutter_riverpod/flutter_riverpod.dart';

import '../../../core/connection/connection_summary.dart';
import '../../../core/focus/focus_memory.dart';
import '../../../core/layout/dock_insets.dart';
import '../../../core/layout/window_chrome_inset.dart';
import '../../../core/p2p/p2p_service.dart';
import '../../../core/player/input_capabilities.dart';
import '../../../core/update/update_provider.dart';
import '../../../l10n/l10n.dart';
import '../../widgets/ambient_backdrop_provider.dart';
import '../../widgets/connection_tone_color.dart';
import '../../widgets/window_chrome/window_title_row.dart';
import '../connections/backup_section.dart';
import '../connections/connections_constellation_card.dart';
import 'apple_settings_root.dart';
import 'settings_controller.dart';
import 'settings_nav.dart';
import '../../../core/sources/mydia/source_link.dart';
import '../../../core/sources/sources_providers.dart'
    show activeSourceIdProvider, isWebProvider, mydiaAccountCountProvider;
import 'widgets/settings_identity.dart';
import 'widgets/settings_idiom.dart';
import 'widgets/settings_row.dart';
import 'widgets/settings_section.dart';
import 'widgets/settings_sections.dart';
import 'widgets/update_card.dart';

export 'widgets/settings_sections.dart' show updateCheckSubtitle;

/// The settings screen.
///
/// Read-only facts live in the hero; everything below it is something you can
/// change or somewhere you can go. The old screen gave a relay URL and a logout
/// button identical tiles, which is what this split fixes.
///
/// Sections fail independently. A preferences read that fails must not take the
/// screen down with it: someone opening settings while something is broken is
/// quite likely there to sign out or collect diagnostics.
class SettingsScreen extends ConsumerWidget {
  const SettingsScreen({super.key, this.backupRequest});

  /// Set when the route asks for Backup & sync (`section=backup`), which is
  /// then scrolled into view once laid out. Each request carries a new value
  /// (see [backupRequestLocation]), so asking again while Settings is already
  /// on that route scrolls back to it.
  final String? backupRequest;

  /// Builds Settings' title-bar header.
  ///
  /// A static, `@visibleForTesting` seam rather than inlined in [build]:
  /// `build` also wires up `settingsControllerProvider`, `sourceViaP2pProvider`,
  /// `p2pStatusNotifierProvider` (which starts a real native P2P node) and
  /// `updateProvider`, all far too expensive to satisfy in a widget test that
  /// only wants to check where the cast button lands. This is the exact
  /// widget [build] puts in `Scaffold.appBar`, not a mirror of it.
  @visibleForTesting
  static PreferredSizeWidget header(BuildContext context) {
    return WindowTitleBar(
      height: WindowTitleRow.heightOf(context),
      title: Text(
        context.l10n.settingsTitle,
        style: Theme.of(context).textTheme.titleLarge,
      ),
    );
  }

  @override
  Widget build(BuildContext context, WidgetRef ref) {
    // iOS gets Apple's root list of categories, each its own page. Branch
    // before watching anything, so the root watches only what it draws.
    if (SettingsIdiom.of(context) == SettingsIdiom.ios) {
      return const AppleSettingsRoot();
    }
    final settingsAsync = ref.watch(settingsControllerProvider);
    final activeId = ref.watch(activeSourceIdProvider);
    final isP2P =
        activeId != null &&
        (ref.watch(sourceViaP2pProvider(activeId)).value ?? false);
    final p2pStatus = ref.watch(p2pStatusNotifierProvider);
    final currentVersion = ref.watch(updateProvider).currentVersion;
    final manyMydiaAccounts = ref.watch(mydiaAccountCountProvider) > 1;

    // Settings shows the calm static backdrop, never a stale title image
    // (plan U5 / AE3).
    publishBackdropSource(ref, BackdropSource.none);

    // Riverpod 3 renamed valueOrNull to value (nullable).
    final settings = settingsAsync.value;
    final summary = ConnectionSummary.from(
      isP2P: isP2P,
      type: p2pStatus.peerConnectionType,
      isInitialized: p2pStatus.isInitialized,
    );
    final horizontal = MediaQuery.sizeOf(context).width >= 600 ? 26.0 : 14.0;

    // On a television the list is one focus memory region: a move back into
    // it from the title bar returns to the row that left it. Each section is
    // given its place so its rows order against the others' (see
    // SettingsFocusOrder); the update card sits above them all.
    final directional = InputCapabilities.directionalPrimary;
    Widget section(int order, Widget child) =>
        directional ? SettingsFocusOrder(order: order, child: child) : child;
    Widget list(Widget child) => directional
        ? FocusMemoryRegion(
            entry: FocusMemoryEntry.firstVisible,
            debugLabel: 'settings',
            child: child,
          )
        : child;
    const updateCard = UpdateCard();

    // Settings sits in the shell's content column, whose leading inset the
    // shell already narrows by the sidebar width, so its own `WindowTitleRow`
    // (via `WindowTitleBar`, below) draws into the band directly rather than
    // going through a separate desktop cast overlay. The body has to sit
    // under `removeBand`, or the ambient `MediaQuery.padding.top` still
    // carries the band on top of the app bar's own reserved height.
    return WindowChromeInsets.removeBand(
      child: Builder(
        builder: (context) => Scaffold(
          backgroundColor: Colors.transparent,
          appBar: header(context),
          // An explicit padding turns off ListView's own MediaQuery bottom
          // inset, so the dock's height has to be reserved here by hand.
          body: SettingsInitialFocus(
            child: list(
              ListView(
                padding: EdgeInsets.fromLTRB(
                  horizontal,
                  20,
                  horizontal,
                  DockInsets.bottomOf(context),
                ),
                children: [
                  Center(
                    child: ConstrainedBox(
                      constraints: const BoxConstraints(maxWidth: 660),
                      child: Column(
                        crossAxisAlignment: CrossAxisAlignment.stretch,
                        children: [
                          // With several Mydia accounts this would name only the
                          // bound one; each instance's own screen carries it.
                          if (!manyMydiaAccounts)
                            SettingsIdentity(
                              username: settings?.username ?? '',
                              serverUrl: settings?.serverUrl ?? '',
                            ),
                          if (directional)
                            const FocusMemoryItem(
                              id: 'update-card',
                              index: 0,
                              child: updateCard,
                            )
                          else
                            updateCard,
                          // Between the update card (item 0) and the first
                          // section (item 100) in the television's focus order.
                          if (directional)
                            const FocusMemoryItem(
                              id: 'connections-card',
                              index: 1,
                              child: ConnectionsConstellationCard(),
                            )
                          else
                            const ConnectionsConstellationCard(),
                          // The web player has no cloud backup.
                          if (!ref.watch(isWebProvider)) ...[
                            const SizedBox(height: 18),
                            // After the connections card (item 1), before the
                            // first section (item 100).
                            FocusMemoryItem(
                              id: 'backup-section',
                              index: 2,
                              child: _RevealOnRequest(
                                request: backupRequest,
                                child: const BackupSection(
                                  key: Key('settings-backup-section'),
                                ),
                              ),
                            ),
                          ],
                          const SizedBox(height: 18),
                          section(
                            1,
                            PlaybackVideoSection(
                              settings: settings,
                              failed: settingsAsync.hasError,
                            ),
                          ),
                          const SizedBox(height: 18),
                          section(
                            2,
                            PlaybackSkippingSection(
                              settings: settings,
                              failed: settingsAsync.hasError,
                            ),
                          ),
                          const SizedBox(height: 18),
                          section(3, const AppearanceSettingsSection()),
                          const SizedBox(height: 18),
                          section(4, _ManageSection(connection: summary)),
                          VersionFooter(version: currentVersion),
                        ],
                      ),
                    ),
                  ),
                ],
              ),
            ),
          ),
        ),
      ),
    );
  }
}

/// Scrolls [child] into view after layout for each new non-null [request],
/// as the pairing notice's "View" asks for Backup & sync.
class _RevealOnRequest extends StatefulWidget {
  const _RevealOnRequest({required this.request, required this.child});

  final String? request;
  final Widget child;

  @override
  State<_RevealOnRequest> createState() => _RevealOnRequestState();
}

class _RevealOnRequestState extends State<_RevealOnRequest> {
  @override
  void initState() {
    super.initState();
    if (widget.request != null) _revealAfterFrame();
  }

  @override
  void didUpdateWidget(_RevealOnRequest oldWidget) {
    super.didUpdateWidget(oldWidget);
    if (widget.request != null && widget.request != oldWidget.request) {
      _revealAfterFrame();
    }
  }

  void _revealAfterFrame() {
    WidgetsBinding.instance.addPostFrameCallback((_) {
      if (!mounted) return;
      Scrollable.ensureVisible(
        context,
        duration: const Duration(milliseconds: 300),
        curve: Curves.easeOutCubic,
      );
    });
  }

  @override
  Widget build(BuildContext context) => widget.child;
}

/// Hands focus to the first focusable row when Settings opens on a television.
///
/// A remote has no pointer, so without this the first D-pad press only
/// establishes focus instead of moving it and the screen opens with no visible
/// target. Elsewhere focus is left alone: a phone or desktop has no use for an
/// initial ring.
///
/// Later focus moves scroll the target into view through Flutter's default
/// traversal, which calls `Scrollable.ensureVisible`. That works here because
/// the settings sections sit in a `Column`, which builds every row, rather than
/// in lazily built sliver children.
class SettingsInitialFocus extends StatefulWidget {
  const SettingsInitialFocus({
    super.key,
    required this.child,
    this.directionalPrimary,
  });

  final Widget child;

  /// Overrides [InputCapabilities.directionalPrimary], which tests cannot set.
  final bool? directionalPrimary;

  @override
  State<SettingsInitialFocus> createState() => _SettingsInitialFocusState();
}

class _SettingsInitialFocusState extends State<SettingsInitialFocus> {
  @override
  void initState() {
    super.initState();
    if (!(widget.directionalPrimary ?? InputCapabilities.directionalPrimary)) {
      return;
    }
    WidgetsBinding.instance.addPostFrameCallback((_) {
      if (!mounted) return;
      final scope = FocusScope.of(context);
      // Respect a descendant that already claimed focus, such as an
      // autofocusing control.
      if (scope.focusedChild != null) return;
      scope.nextFocus();
    });
  }

  @override
  Widget build(BuildContext context) => widget.child;
}

class _ManageSection extends ConsumerWidget {
  const _ManageSection({required this.connection});

  final ConnectionSummary connection;

  @override
  Widget build(BuildContext context, WidgetRef ref) {
    return SettingsSection(
      label: context.l10n.settingsManageSection,
      children: [
        SettingsRow.navigation(
          title: context.l10n.settingsDiagnostics,
          subtitle: context.l10n.connectionLabel(connection),
          subtitleDotColor: connectionToneColor(connection.tone),
          onTap: () => SettingsNavScope.of(context).openDiagnostics(),
        ),
        ...remoteControlRows(context, ref),
        ...updateRows(context, ref),
      ],
    );
  }
}

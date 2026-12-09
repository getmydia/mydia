/// What each settings category shows inside the desktop dialog, and how its
/// rows navigate there.
library;

import 'package:material_ui/material_ui.dart';
import 'package:flutter_riverpod/flutter_riverpod.dart';
import 'package:go_router/go_router.dart';

import '../../../../core/sources/source.dart';
import '../../../../core/sources/sources_providers.dart';
import '../../../../l10n/l10n.dart';
import '../../detail/detail_links.dart';
import '../../connections/account_detail_page.dart';
import '../../connections/backup_section.dart';
import '../../connections/connections_hub.dart';
import '../../sources/mydia_instance_screen.dart';
import '../diagnostics_screen.dart';
import '../settings_controller.dart';
import '../settings_nav.dart';
import '../widgets/settings_idiom.dart';
import '../widgets/settings_sections.dart';
import 'settings_dialog.dart';

/// The inset around a pane's body: System Settings' tighter 20 under the
/// Apple idioms (only macOS hosts the dialog), 40 elsewhere.
EdgeInsets settingsBodyPadding(BuildContext context) =>
    SettingsIdiom.of(context).isApple
    ? const EdgeInsets.fromLTRB(20, 4, 20, 24)
    : const EdgeInsets.fromLTRB(40, 4, 40, 24);

Widget settingsRootPage(SettingsCategory category) => switch (category) {
  SettingsCategory.connections => const _ConnectionsPage(),
  _ => _CategoryPane(
    category: category,
    body: (padding) =>
        SettingsCategoryBody(category: category, padding: padding),
  ),
};

/// What a category shows, scrollable and inset by [padding]: the dialog's
/// pane body, and on iOS the whole of the category's pushed page.
class SettingsCategoryBody extends ConsumerWidget {
  const SettingsCategoryBody({
    super.key,
    required this.category,
    required this.padding,
    this.connectionsSection,
    this.wideConnectionsHeader = false,
  });

  final SettingsCategory category;
  final EdgeInsets padding;

  /// The hub section to scroll to; only read for connections.
  final String? connectionsSection;

  /// Whether the hub draws its wide constellation header.
  final bool wideConnectionsHeader;

  @override
  Widget build(BuildContext context, WidgetRef ref) => switch (category) {
    SettingsCategory.connections => ConnectionsHubBody(
      padding: padding,
      initialSection: connectionsSection,
      wideHeader: wideConnectionsHeader,
    ),
    SettingsCategory.backup => SingleChildScrollView(
      padding: padding,
      child: const BackupSection(key: Key('settings-backup-section')),
    ),
    SettingsCategory.playback => _playback(ref),
    SettingsCategory.appearance => ListView(
      padding: padding,
      children: const [AppearanceSettingsSection(showLabel: false)],
    ),
    SettingsCategory.diagnostics => DiagnosticsBody(padding: padding),
    SettingsCategory.about => ListView(
      padding: padding,
      children: const [AboutSettingsSection()],
    ),
  };

  Widget _playback(WidgetRef ref) {
    final settings = ref.watch(settingsControllerProvider);
    return ListView(
      padding: padding,
      children: [
        PlaybackVideoSection(
          settings: settings.value,
          failed: settings.hasError,
        ),
        const SizedBox(height: 22),
        PlaybackSkippingSection(
          settings: settings.value,
          failed: settings.hasError,
        ),
        const SizedBox(height: 22),
        const RemoteControlSection(),
      ],
    );
  }
}

/// A category's root page, titled with the category's sidebar label. The
/// body is built with the idiom's [settingsBodyPadding].
class _CategoryPane extends StatelessWidget {
  const _CategoryPane({required this.category, required this.body});

  final SettingsCategory category;
  final Widget Function(EdgeInsets padding) body;

  @override
  Widget build(BuildContext context) => SettingsPane(
    title: category.label(context.l10n),
    description: category.description(context.l10n),
    child: body(settingsBodyPadding(context)),
  );
}

/// The hub under its wide constellation, which already names the page, so
/// the pane header holds only the close button.
class _ConnectionsPage extends StatefulWidget {
  const _ConnectionsPage();

  @override
  State<_ConnectionsPage> createState() => _ConnectionsPageState();
}

class _ConnectionsPageState extends State<_ConnectionsPage> {
  ValueNotifier<String?>? _requests;

  /// The section handed to the hub for one frame. Dropping it afterwards
  /// lets the next request for the same section reach the hub as a change.
  String? _section;

  @override
  void didChangeDependencies() {
    super.didChangeDependencies();
    final requests = SettingsDialogScope.of(context).connectionsSection;
    if (identical(requests, _requests)) return;
    _requests?.removeListener(_take);
    _requests = requests..addListener(_take);
    // A dialog opened on a section (`/settings/paired-devices`) asked
    // before this pane mounted.
    final pending = requests.value;
    if (pending != null) {
      requests.value = null;
      _show(pending);
    }
  }

  @override
  void dispose() {
    _requests?.removeListener(_take);
    super.dispose();
  }

  void _take() {
    final requests = _requests;
    final section = requests?.value;
    if (requests == null || section == null) return;
    requests.value = null;
    setState(() => _show(section));
  }

  void _show(String section) {
    _section = section;
    WidgetsBinding.instance.addPostFrameCallback((_) {
      if (mounted) setState(() => _section = null);
    });
  }

  @override
  Widget build(BuildContext context) => SettingsPane(
    title: null,
    child: SettingsCategoryBody(
      category: SettingsCategory.connections,
      padding: settingsBodyPadding(context),
      connectionsSection: _section,
      wideConnectionsHeader: true,
    ),
  );
}

class _MydiaInstancePage extends ConsumerWidget {
  const _MydiaInstancePage({required this.sourceId});

  final SourceId sourceId;

  @override
  Widget build(BuildContext context, WidgetRef ref) {
    final account = mydiaAccountFor(
      ref.watch(sourceRecordsProvider).value,
      sourceId,
    );
    return SettingsPane(
      title: account?.displayName ?? context.l10n.commonServer,
      child: MydiaInstanceBody(
        sourceId: sourceId,
        padding: settingsBodyPadding(context),
      ),
    );
  }
}

class _AccountDetailPage extends ConsumerWidget {
  const _AccountDetailPage({required this.accountId});

  final String accountId;

  @override
  Widget build(BuildContext context, WidgetRef ref) {
    final account = ref
        .watch(sourceRecordsProvider)
        .value
        ?.accounts
        .where((r) => r.account.id == accountId)
        .firstOrNull
        ?.account;
    return SettingsPane(
      title: account?.displayName ?? context.l10n.commonServer,
      child: AccountDetailBody(
        accountId: accountId,
        padding: settingsBodyPadding(context),
      ),
    );
  }
}

/// Settings navigation inside the dialog. Destinations that need the whole
/// window close the dialog before the router takes over, so the dialog never
/// sits over an add-a-server flow or a different source's home.
class DialogSettingsNav implements SettingsNav {
  DialogSettingsNav({required this.scope, required this.router});

  final SettingsDialogScope scope;
  final GoRouter router;

  /// Null once the dialog has closed; every use then does nothing.
  NavigatorState? get _connections =>
      scope.paneNavigator(SettingsCategory.connections);

  @override
  void openInstance(SourceId id) => _connections?.push(
    MaterialPageRoute<void>(builder: (_) => _MydiaInstancePage(sourceId: id)),
  );

  /// Selects [category] while the dialog is open. Its controller is disposed
  /// as the dialog starts closing, and a toast action (the pairing notice's
  /// "View") can fire after that; then this does nothing.
  void _select(SettingsCategory category) {
    if (!scope.isOpen()) return;
    scope.select(category);
  }

  @override
  void openDiagnostics() => _select(SettingsCategory.diagnostics);

  /// Paired devices are a section of the hub; the dialog returns the pane to
  /// its root and selects it.
  @override
  void openPairedDevices() {
    if (!scope.isOpen()) return;
    scope.connectionsSection.value = 'devices';
  }

  @override
  void openBackup() => _select(SettingsCategory.backup);

  @override
  void openConnections() => _select(SettingsCategory.connections);

  @override
  void openAccount(String accountId) => _connections?.push(
    MaterialPageRoute<void>(
      builder: (_) => _AccountDetailPage(accountId: accountId),
    ),
  );

  /// Called after the removal's awaits, by which time the dialog may have
  /// closed; then there is nothing to pop.
  @override
  void accountRemoved() => _connections?.popUntil((route) => route.isFirst);

  @override
  void instanceRemoved() => _connections?.popUntil((route) => route.isFirst);

  @override
  void addServer({SourceKind? kind}) =>
      _closeThen(() => router.push(addServerLocation(kind)));

  @override
  void reauth(SourceKind kind, String accountId) => _closeThen(
    () => router.push('/sources/add/${kind.name}?account=$accountId'),
  );

  @override
  void switchedTo(SourceId id) =>
      _closeThen(() => router.go(sourceHomeLocation(id)));

  void _closeThen(VoidCallback next) {
    scope.close();
    next();
  }
}

/// Where a settings row goes when it leads somewhere.
///
/// The same bodies render on the mobile routes and inside the desktop
/// settings dialog. On mobile a row pushes a route; in the dialog it pushes
/// onto the dialog's own navigator, or closes the dialog first when the
/// destination needs the whole window. Bodies ask this rather than the router
/// so neither host has to know about the other.
library;

import 'package:flutter/widgets.dart';
import 'package:go_router/go_router.dart';

import '../../../core/sources/source.dart';
import '../detail/detail_links.dart';
import 'dialog/settings_dialog.dart' show SettingsCategory;
import 'widgets/settings_idiom.dart';

abstract interface class SettingsNav {
  /// One Mydia instance's settings.
  void openInstance(SourceId id);

  void openDiagnostics();

  void openPairedDevices();

  /// Backup & sync.
  void openBackup();

  /// The Servers & devices hub.
  void openConnections();

  /// One account's detail page.
  void openAccount(String accountId);

  /// The account on screen was just removed from this device.
  void accountRemoved();

  /// The instance on screen was just removed from this device.
  void instanceRemoved();

  /// Add a server: straight to [kind]'s form when given, otherwise the
  /// kind picker.
  void addServer({SourceKind? kind});

  /// Sign in again, or change a connection's address or servers.
  void reauth(SourceKind kind, String accountId);

  /// A Plex Home user switch landed on [id].
  void switchedTo(SourceId id);
}

/// Settings, scrolled to Backup & sync.
const settingsBackupLocation = '/settings?section=backup';

/// [settingsBackupLocation] with a value unique to this request, so asking
/// again while Settings already shows the section still scrolls to it.
String backupRequestLocation() =>
    '$settingsBackupLocation&request=${DateTime.now().microsecondsSinceEpoch}';

/// The [SettingsScreen.backupRequest] a Settings route at [uri] carries.
String? backupRequestOf(Uri uri) =>
    uri.queryParameters['section'] == 'backup' ? uri.query : null;

/// One category's page under the iOS settings root.
String settingsCategoryLocation(SettingsCategory category) =>
    '/settings/page/${category.name}';

/// The `/settings` route's redirect. Under the iOS idiom Backup & sync is a
/// page of its own rather than a section of the root list, so a backup deep
/// link (the pairing notice's "View") lands on that page. Takes the idiom
/// so tests can drive it without a platform.
String? settingsRedirect(Uri uri, SettingsIdiom idiom) =>
    idiom == SettingsIdiom.ios && backupRequestOf(uri) != null
    ? settingsCategoryLocation(SettingsCategory.backup)
    : null;

/// Where adding a server of [kind] starts; the kind picker when null.
String addServerLocation(SourceKind? kind) =>
    kind == null ? '/sources/add' : '/sources/add/${kind.name}';

/// The routes the screens used before the dialog existed.
class RouterSettingsNav implements SettingsNav {
  const RouterSettingsNav(this._router);

  final GoRouter _router;

  @override
  void openInstance(SourceId id) => _router.push('/sources/manage/${id.value}');

  @override
  void openDiagnostics() => _router.push('/settings/diagnostics');

  @override
  void openPairedDevices() => _router.push('/sources/manage?section=devices');

  /// Backup & sync is a section of Settings itself.
  @override
  void openBackup() => _router.go(backupRequestLocation());

  @override
  void openConnections() => _router.push('/sources/manage');

  @override
  void openAccount(String accountId) =>
      _router.push('/sources/manage/account/$accountId');

  /// Steps back to the hub, and only while the router is still on the
  /// account detail page: removal may already have sent it elsewhere. A
  /// page loaded directly has nothing to pop, so it goes to the hub.
  @override
  void accountRemoved() {
    if (!_topPath.startsWith('/sources/manage/account/')) return;
    if (_router.canPop()) {
      _router.pop();
    } else {
      _router.go('/sources/manage');
    }
  }

  /// Removing the last or current source can already have sent the router
  /// elsewhere (add-a-server); only step back if still on the instance.
  @override
  void instanceRemoved() {
    if (_topPath.startsWith('/sources/manage/')) _router.go('/sources/manage');
  }

  /// The top page's path. `currentConfiguration.uri` stays on the base
  /// location under a pushed page, so it never shows a pushed account.
  String get _topPath => _router.state.uri.path;

  @override
  void addServer({SourceKind? kind}) => _router.push(addServerLocation(kind));

  @override
  void reauth(SourceKind kind, String accountId) =>
      _router.push('/sources/add/${kind.name}?account=$accountId');

  @override
  void switchedTo(SourceId id) => _router.go(sourceHomeLocation(id));
}

class SettingsNavScope extends InheritedWidget {
  const SettingsNavScope({super.key, required this.nav, required super.child});

  final SettingsNav nav;

  /// The enclosing dialog's nav, or the router's when there is none.
  static SettingsNav of(BuildContext context) =>
      context.dependOnInheritedWidgetOfExactType<SettingsNavScope>()?.nav ??
      RouterSettingsNav(GoRouter.of(context));

  @override
  bool updateShouldNotify(SettingsNavScope oldWidget) => nav != oldWidget.nav;
}

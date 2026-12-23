import 'package:material_ui/material_ui.dart';
import 'package:go_router/go_router.dart';
import 'package:riverpod_annotation/riverpod_annotation.dart';

// Conditional import for web URL handling
import 'web_url_stub.dart'
    if (dart.library.js_interop) 'web_url.dart'
    as web_url;
import 'source_detail_routes.dart';
import '../sources/all_servers_inclusion.dart';
import '../sources/source.dart';
import '../sources/lock/source_lock_controller.dart';
import '../sources/sources_providers.dart';
import '../../domain/sources/library.dart';
import '../../presentation/screens/sources/unlock_screen.dart';
import '../../presentation/screens/sources/source_player_route.dart';
import '../../presentation/screens/sources/source_search_screen.dart';
import '../../presentation/screens/home/home_screen.dart';
import '../../presentation/screens/home/home_scope.dart';
import '../../presentation/screens/all_servers/all_servers_cards.dart';
import '../../presentation/screens/all_servers/all_servers_collections_screen.dart';
import '../../presentation/screens/all_servers/all_servers_grid_screen.dart';
import '../../presentation/screens/all_servers/all_servers_listing_screen.dart';
import '../../presentation/screens/all_servers/all_servers_search_screen.dart';
import '../../presentation/screens/filter/filter_screen.dart';
import '../../presentation/screens/sources/source_library_screen.dart';
import '../../presentation/screens/detail/detail_links.dart' show SourceListing;
import '../../presentation/screens/calendar/calendar_screen.dart';
import '../../presentation/screens/collections/collections_screen.dart';
import '../../presentation/screens/continue_watching/continue_watching_screen.dart';
import '../../presentation/screens/favorites/favorites_screen.dart';
import '../../presentation/screens/recently_added/recently_added_screen.dart';
import '../../presentation/screens/unwatched/unwatched_screen.dart';
import '../../presentation/screens/login_screen.dart';
import '../../presentation/screens/sources/add_folder_screen.dart';
import '../../presentation/screens/sources/add_source_screen.dart';
import '../../presentation/screens/sources/add_s3_screen.dart';
import '../../presentation/screens/backup/restore_backup_screen.dart';
import '../backup/backup_controller.dart' show BackupStoreKind;
import '../../presentation/screens/sources/add_smb_screen.dart';
import '../../presentation/screens/sources/add_webdav_screen.dart';
import '../sources/files/files_account.dart'
    show isS3AccountId, isSmbAccountId, kFilesLocalAccountId;
import '../../presentation/screens/connections/account_detail_page.dart';
import '../../presentation/screens/connections/connections_hub.dart';
import '../../presentation/screens/sources/mydia_instance_screen.dart';
import '../../presentation/screens/sources/plex_sign_in_screen.dart';
import '../../presentation/screens/sources/jellyfin_connect_screen.dart';
import '../../presentation/screens/sources/stash_connect_screen.dart';
import '../../presentation/screens/settings/apple_settings_page.dart';
import '../../presentation/screens/settings/dialog/settings_dialog.dart'
    show SettingsCategory;
import '../../presentation/screens/settings/settings_nav.dart'
    show backupRequestOf, settingsRedirect;
import '../../presentation/screens/settings/widgets/settings_idiom.dart';
import '../../presentation/screens/settings/settings_screen.dart';
import '../../presentation/screens/settings/diagnostics_screen.dart';
import '../../presentation/screens/player/queue_player_screen.dart';
import '../../presentation/screens/downloads/downloads_screen.dart';
import '../../l10n/l10n.dart';
import '../../presentation/widgets/app_shell.dart';
import '../../presentation/widgets/shell_rail_inset.dart' show ShellPageInset;
import '../config/web_config.dart' show isInstanceHostedWeb;
import 'navigator_keys.dart';
import 'page_cover_observer.dart';
import 'shell_pages.dart';
import 'legacy_routes.dart';

part 'app_router.g.dart';

/// Global key for the navigator used by the app shell
final _shellNavigatorKey = GlobalKey<NavigatorState>();

/// Simple ChangeNotifier to trigger GoRouter refreshes.
/// What the redirect decides on is read directly from the providers in the
/// redirect callback.
class _RouterRefreshNotifier extends ChangeNotifier {
  void refresh() {
    debugPrint('[AppRouter] _RouterRefreshNotifier.refresh() called');
    notifyListeners();
  }
}

/// The `PlayerScreen` constructor arguments encoded in `/player/:type/:id`'s
/// query string.
///
/// Extracted out of the `GoRoute`'s `builder` so a test can assert this
/// mapping directly against a plain [Uri] — `builder` itself needs a live
/// `BuildContext`/`GoRouterState`, which is exactly the seam this avoids.
/// This is the other half of the contract `resolveLoadContentRoute`
/// (`app.dart`) writes to: whatever that function puts in a route's query
/// string, this reads back out.
@immutable
class PlayerRouteParams {
  final String? fileId;
  final String? title;
  final String? showId;
  final int? seasonNumber;
  final int? resumeSeconds;
  final String? audioTrack;
  final String? subtitleTrack;
  final bool autoplay;

  const PlayerRouteParams({
    this.fileId,
    this.title,
    this.showId,
    this.seasonNumber,
    this.resumeSeconds,
    this.audioTrack,
    this.subtitleTrack,
    this.autoplay = true,
  });

  factory PlayerRouteParams.fromUri(Uri uri) {
    final query = uri.queryParameters;
    return PlayerRouteParams(
      fileId: query['fileId'],
      title: query['title'],
      showId: query['showId'],
      seasonNumber: int.tryParse(query['seasonNumber'] ?? ''),
      resumeSeconds: int.tryParse(query['resume'] ?? ''),
      audioTrack: query['audioTrack'],
      subtitleTrack: query['subtitleTrack'],
      // Absent means the default (true, i.e. play). Only a remote
      // `LoadContent` with `autoplay: false` ever sends this param.
      autoplay: query['autoplay'] != 'false',
    );
  }
}

SourceId? _sourceIdIn(String location) {
  if (!location.startsWith('/s/')) return null;
  final segment = location.substring(3).split('/').first;
  if (segment.isEmpty) return null;
  // matchedLocation stays percent-encoded; the route decodes it later.
  try {
    return SourceId(Uri.decodeComponent(segment));
  } on ArgumentError {
    return SourceId(segment);
  } on FormatException {
    return SourceId(segment);
  }
}

/// Builder for the unprefixed pre-instance routes. They stay registered so
/// go_router matches them, but `appRedirect` always moves them first.
/// A source's search; `?q=` fills the box, which is where the legacy
/// `/search?q=` redirect lands.
GoRoute sourceSearchRoute() => GoRoute(
  path: '/s/:sourceId/search',
  name: 'source_search',
  builder: (context, state) => SourceSearchScreen(
    sourceId: SourceId(state.pathParameters['sourceId']!),
    initialQuery: state.uri.queryParameters['q'],
  ),
);

/// `/settings` and the iOS category pages under it
/// (`/settings/page/:category`). [rootBuilder] replaces only the root page,
/// so tests can exercise the pages and redirects without the whole provider
/// graph SettingsScreen needs. [idiom] stands in for
/// [SettingsIdiom.platformDefault], read on every redirect, so tests can ask
/// for iOS on a Linux host.
///
/// The category pages exist only under the iOS idiom; anywhere else they
/// redirect to `/settings`. `shellPages` insets only top-level routes, so a
/// page here wraps itself in [ShellPageInset] to clear the iPad sidebar.
GoRoute buildSettingsRoute({
  GoRouterWidgetBuilder? rootBuilder,
  SettingsIdiom? idiom,
}) {
  SettingsIdiom currentIdiom() => idiom ?? SettingsIdiom.platformDefault;
  return GoRoute(
    path: '/settings',
    name: 'settings',
    redirect: (context, state) => settingsRedirect(state.uri, currentIdiom()),
    builder:
        rootBuilder ??
        (context, state) =>
            SettingsScreen(backupRequest: backupRequestOf(state.uri)),
    routes: [
      GoRoute(
        path: 'page/:category',
        name: 'settings_category',
        redirect: (context, state) =>
            currentIdiom() != SettingsIdiom.ios ||
                _settingsCategoryOf(state) == null
            ? '/settings'
            : null,
        pageBuilder: (context, state) => shellPage(
          state,
          ShellPageInset(
            child: AppleSettingsPage(
              // The redirect above has already turned away unknown names.
              category:
                  _settingsCategoryOf(state) ?? SettingsCategory.connections,
            ),
          ),
        ),
      ),
    ],
  );
}

SettingsCategory? _settingsCategoryOf(GoRouterState state) =>
    SettingsCategory.values.asNameMap()[state.pathParameters['category']];

Widget _legacyStub(BuildContext context, GoRouterState state) =>
    const SizedBox.shrink();

/// The listings every Mydia source shows: path, route name, screen. The paths
/// are `SourceListing.segment`.
final List<(String, String, Widget Function(SourceId))> _sourceListings = [
  (
    SourceListing.collections.segment,
    'source_collections',
    (id) => CollectionsScreen(sourceId: id),
  ),
  (
    SourceListing.calendar.segment,
    'source_calendar',
    (id) => CalendarScreen(sourceId: id),
  ),
  (
    SourceListing.favorites.segment,
    'source_favorites',
    (id) => FavoritesScreen(sourceId: id),
  ),
  (
    SourceListing.unwatched.segment,
    'source_unwatched',
    (id) => UnwatchedScreen(sourceId: id),
  ),
  (
    SourceListing.recentlyAdded.segment,
    'source_recently_added',
    (id) => RecentlyAddedScreen(sourceId: id),
  ),
  (
    SourceListing.continueWatching.segment,
    'source_continue_watching',
    (id) => ContinueWatchingScreen(sourceId: id),
  ),
];

/// The `/all*` redirect, held while saved sources are still loading so a
/// cold start does not read an empty set and bounce to `/`. The router
/// refreshes when loading ends.
String? allServersRouteRedirect({
  required bool sourcesLoading,
  required int included,
}) => sourcesLoading ? null : allServersRedirect(included);

/// The Mydia sign-in form, the only add-server page on web.
const _addMydiaLocation = '/sources/add/mydia';

/// Where `/sources/add/mydia` redirects: an instance-hosted web player that
/// already shows its Mydia server cannot add servers of its own. With none
/// to show it must stay: `/` would send it straight back here.
String? addMydiaRouteRedirect({
  required bool hasMydia,
  bool? instanceHostedWeb,
}) => (instanceHostedWeb ?? isInstanceHostedWeb) && hasMydia ? '/' : null;

/// Where signing files account [accountId] in again goes: Add folder for
/// this device's folders, the SMB, S3 or WebDAV form, address filled in, for
/// a share or bucket.
String filesReauthLocation(String? accountId) =>
    accountId == null || accountId == kFilesLocalAccountId
    ? '/sources/add/folder'
    : Uri(
        path: isSmbAccountId(accountId)
            ? '/sources/add/smb'
            : isS3AccountId(accountId)
            ? '/sources/add/s3'
            : '/sources/add/webdav',
        queryParameters: {'account': accountId},
      ).toString();

/// Where the router sends [location], or null to stay. Pure, so the rules
/// are testable without a router.
String? appRedirect({
  required String location,
  required bool sourcesLoading,
  required List<Source> sources,
  Set<SourceId> gated = const {},
  String? fullLocation,
  String? Function(Uri uri)? legacy,
  bool isWeb = false,
}) {
  // A locked or hidden source opens only after unlocking. Same screen for
  // both, so a deep link never confirms that a hidden source exists.
  final target = _sourceIdIn(location);
  if (target != null && gated.contains(target)) {
    return unlockLocation(fullLocation ?? location);
  }
  // Web keeps Mydia servers only (see `sourceKindAllowedOnWeb`), so there is
  // no kind to pick and the other kinds' forms could never save anything.
  if (isWeb &&
      location != _addMydiaLocation &&
      (location == '/sources/add' || location.startsWith('/sources/add/'))) {
    return _addMydiaLocation;
  }
  // Held while loading: the instance ids a legacy location maps to are not
  // known yet. The router refreshes when loading ends.
  if (sourcesLoading) return null;
  // Where the unprefixed pre-instance locations live now. A gated result
  // is gated on the next pass.
  final moved = legacy?.call(Uri.parse(fullLocation ?? location));
  if (moved != null) return moved;

  final isUnlockRoute = location == '/unlock';

  final isLoginRoute = location == '/login';
  // Reached from the login screen's "Connect another server instead" and
  // "Show hidden servers" (Manage servers, after the unlock screen), and
  // "Restore from backup" on both.
  final isSignedOutSourcesRoute =
      location == '/sources/add' ||
      location.startsWith('/sources/add/') ||
      location == '/sources/manage' ||
      location == restoreBackupLocation;

  // With any one source the app is usable; `/` has already moved to All
  // servers or the active source. With none, the only place to go is add-a-server.
  if (sources.isEmpty &&
      !isLoginRoute &&
      !isUnlockRoute &&
      !isSignedOutSourcesRoute) {
    return isWeb ? _addMydiaLocation : '/sources/add';
  }
  return null;
}

@Riverpod(keepAlive: true)
GoRouter appRouter(Ref ref) {
  debugPrint('[AppRouter] Creating appRouter provider');

  // Simple notifier just to trigger GoRouter refreshes
  final refreshNotifier = _RouterRefreshNotifier();

  // A first third-party source (Plex, Jellyfin or Stash) makes the app usable without Mydia.
  ref.listen(thirdPartySourcesProvider, (_, _) => refreshNotifier.refresh());
  ref.listen(sourcesLoadingProvider, (_, _) => refreshNotifier.refresh());
  ref.listen(selectedSourceIdProvider, (_, _) => refreshNotifier.refresh());
  // Where an old unprefixed location lands depends on which instances exist.
  ref.listen(legacyMydiaSourceIdProvider, (_, _) => refreshNotifier.refresh());
  ref.listen(mydiaSourceIdsProvider, (_, _) => refreshNotifier.refresh());
  // Whether `/` and `/all*` open All servers depends on how many servers it
  // includes, counted from providers this router already reads. Listening
  // to a provider that joins the source list with the All servers choices
  // (both derived from the stored records) broke Riverpod: a refresh in
  // mid-flush rebuilt it twice in one frame, and holding it from this
  // keepAlive router tripped an assertion when the container was disposed.
  // A choice made in Manage servers is picked up by the next redirect.
  int includedCount() => allServersIncluded(
    ref.read(thirdPartySourcesProvider),
    ref.read(allServersChoicesProvider),
    ref.read(gatedSourceIdsProvider),
  ).length;
  // A relock while a gated screen is open sends it to /unlock.
  ref.listen(gatedSourceIdsProvider, (_, _) => refreshNotifier.refresh());

  // Dispose the notifier when the provider is disposed
  ref.onDispose(() {
    debugPrint('[AppRouter] Disposing appRouter provider');
    refreshNotifier.dispose();
  });

  // On web, read the initial route from the browser URL hash.
  // On native platforms, default to home.
  final initialLocation = web_url.getInitialRoute();
  debugPrint('[AppRouter] Initial location: $initialLocation');

  return GoRouter(
    navigatorKey: rootNavigatorKey,
    observers: [ref.read(pageCoverObserverProvider)],
    initialLocation: initialLocation,
    debugLogDiagnostics: true,
    refreshListenable: refreshNotifier,
    redirect: (context, state) {
      final target = appRedirect(
        location: state.matchedLocation,
        sourcesLoading: ref.read(sourcesLoadingProvider),
        sources: ref.read(thirdPartySourcesProvider),
        gated: ref.read(gatedSourceIdsProvider),
        isWeb: ref.read(isWebProvider),
        fullLocation: state.uri.toString(),
        legacy: (uri) => legacyLocation(
          uri,
          legacy: ref.read(legacyMydiaSourceIdProvider),
          mydia: ref.read(mydiaSourceIdsProvider),
          active: ref.read(activeSourceIdProvider),
          allServers: includedCount() >= 2,
        ),
      );
      if (target != null) {
        debugPrint(
          '[AppRouter] Redirecting ${state.matchedLocation} '
          'to $target',
        );
      }
      return target;
    },
    routes: [
      // Login route - outside shell
      GoRoute(
        path: '/login',
        name: 'login',
        parentNavigatorKey: rootNavigatorKey,
        redirect: (context, state) => Uri(
          path: _addMydiaLocation,
          query: state.uri.hasQuery ? state.uri.query : null,
        ).toString(),
        builder: (context, state) => const SizedBox.shrink(),
      ),
      GoRoute(
        path: '/unlock',
        name: 'unlock',
        parentNavigatorKey: rootNavigatorKey,
        builder: (context, state) =>
            UnlockScreen(next: state.uri.queryParameters['next']),
      ),
      GoRoute(
        path: '/sources/add',
        name: 'add_source',
        parentNavigatorKey: rootNavigatorKey,
        builder: (context, state) => const AddSourceScreen(),
      ),
      // Reached from the add-server and sign-in screens. The web player has
      // no cloud backup.
      GoRoute(
        path: restoreBackupLocation,
        name: 'restore_backup',
        parentNavigatorKey: rootNavigatorKey,
        redirect: (context, state) =>
            ref.read(isWebProvider) ? _addMydiaLocation : null,
        // `?store=icloud` opens straight on that store's backup.
        builder: (context, state) => RestoreBackupScreen(
          initialStore: BackupStoreKind.parse(
            state.uri.queryParameters['store'],
          ),
        ),
      ),
      GoRoute(
        path: '/sources/add/plex',
        name: 'add_source_plex',
        parentNavigatorKey: rootNavigatorKey,
        builder: (context, state) => PlexSignInScreen(
          reauthAccountId: state.uri.queryParameters['account'],
        ),
      ),
      GoRoute(
        path: '/sources/add/stash',
        name: 'add_source_stash',
        parentNavigatorKey: rootNavigatorKey,
        builder: (context, state) => StashConnectScreen(
          reauthAccountId: state.uri.queryParameters['account'],
        ),
      ),
      GoRoute(
        path: '/sources/add/folder',
        name: 'add_source_folder',
        parentNavigatorKey: rootNavigatorKey,
        builder: (context, state) => const AddFolderScreen(),
      ),
      GoRoute(
        path: '/sources/add/webdav',
        name: 'add_source_webdav',
        parentNavigatorKey: rootNavigatorKey,
        builder: (context, state) => AddWebDavScreen(
          reauthAccountId: state.uri.queryParameters['account'],
        ),
      ),
      GoRoute(
        path: '/sources/add/smb',
        name: 'add_source_smb',
        parentNavigatorKey: rootNavigatorKey,
        builder: (context, state) =>
            AddSmbScreen(reauthAccountId: state.uri.queryParameters['account']),
      ),
      GoRoute(
        path: '/sources/add/s3',
        name: 'add_source_s3',
        parentNavigatorKey: rootNavigatorKey,
        builder: (context, state) =>
            AddS3Screen(reauthAccountId: state.uri.queryParameters['account']),
      ),
      // Signing a files account in again (`SettingsNav.reauth`): the folder
      // picker for this device, the login form for a WebDAV share.
      GoRoute(
        path: '/sources/add/files',
        name: 'add_source_files',
        parentNavigatorKey: rootNavigatorKey,
        redirect: (context, state) =>
            filesReauthLocation(state.uri.queryParameters['account']),
        builder: (context, state) => const SizedBox.shrink(),
      ),
      GoRoute(
        path: '/sources/add/jellyfin',
        name: 'add_source_jellyfin',
        parentNavigatorKey: rootNavigatorKey,
        builder: (context, state) => JellyfinConnectScreen(
          reauthAccountId: state.uri.queryParameters['account'],
        ),
      ),
      GoRoute(
        path: _addMydiaLocation,
        name: 'add_source_mydia',
        parentNavigatorKey: rootNavigatorKey,
        redirect: (context, state) => addMydiaRouteRedirect(
          // The list appRedirect reads, so the two never bounce between
          // here and `/` over a server only one of them counts.
          hasMydia: ref
              .read(thirdPartySourcesProvider)
              .any((s) => s.kind == SourceKind.mydia),
        ),
        builder: (context, state) =>
            LoginScreen(reauthAccountId: state.uri.queryParameters['account']),
      ),

      GoRoute(
        path: '/sources/manage',
        name: 'manage_sources',
        parentNavigatorKey: rootNavigatorKey,
        builder: (context, state) => ConnectionsHubScreen(
          initialSection: state.uri.queryParameters['section'],
        ),
      ),
      // One account's controls. Before `:sourceId` so `account` is not read
      // as a source id.
      GoRoute(
        path: '/sources/manage/account/:accountId',
        name: 'manage_account',
        parentNavigatorKey: rootNavigatorKey,
        builder: (context, state) =>
            AccountDetailPage(accountId: state.pathParameters['accountId']!),
      ),
      // One Mydia instance's settings; also where `/settings/devices` lands.
      GoRoute(
        path: '/sources/manage/:sourceId',
        name: 'manage_source',
        parentNavigatorKey: rootNavigatorKey,
        builder: (context, state) => MydiaInstanceScreen(
          sourceId: SourceId(state.pathParameters['sourceId']!),
        ),
      ),

      // Shell route for main app with bottom navigation
      ShellRoute(
        navigatorKey: _shellNavigatorKey,
        observers: [ref.read(shellPopupObserverProvider)],
        // go_router forwards the shell navigator's pages to the root
        // observers by default, and PageCoverObserver would then count every
        // shell page (Home, Movies...) as a page covering the shell, hiding
        // the macOS sidebar on all of them.
        notifyRootObserver: false,
        builder: (context, state, child) =>
            AppShell(location: state.matchedLocation, child: child),
        // Every page insets itself by the rail (`shellPages`); the shell
        // navigator spans the window so full-bleed pages can paint under it.
        routes: shellPages([
          GoRoute(path: '/', name: 'home', builder: _legacyStub),
          GoRoute(
            path: '/movies',
            name: 'movies_library',
            builder: _legacyStub,
          ),
          GoRoute(path: '/shows', name: 'shows_library', builder: _legacyStub),
          GoRoute(path: '/filter/:id', name: 'filter', builder: _legacyStub),
          GoRoute(path: '/favorites', name: 'favorites', builder: _legacyStub),
          GoRoute(
            path: '/recently-added',
            name: 'recently_added',
            builder: _legacyStub,
          ),
          GoRoute(
            path: '/continue-watching',
            name: 'continue_watching',
            builder: _legacyStub,
          ),
          GoRoute(path: '/unwatched', name: 'unwatched', builder: _legacyStub),
          GoRoute(path: '/calendar', name: 'calendar', builder: _legacyStub),
          GoRoute(
            path: '/collections',
            name: 'collections',
            builder: _legacyStub,
          ),
          GoRoute(
            path: '/downloads',
            name: 'downloads',
            builder: (context, state) => const DownloadsScreen(),
          ),
          buildSettingsRoute(),
          GoRoute(
            path: '/all',
            name: 'all_servers',
            redirect: (context, state) => allServersRouteRedirect(
              sourcesLoading: ref.read(sourcesLoadingProvider),
              included: includedCount(),
            ),
            builder: (context, state) => const HomeScreen(scope: AllServers()),
          ),
          GoRoute(
            path: '/all/movies',
            name: 'all_servers_movies',
            redirect: (context, state) => allServersRouteRedirect(
              sourcesLoading: ref.read(sourcesLoadingProvider),
              included: includedCount(),
            ),
            builder: (context, state) =>
                const AllServersGridScreen(kind: LibraryKind.movies),
          ),
          GoRoute(
            path: '/all/shows',
            name: 'all_servers_shows',
            redirect: (context, state) => allServersRouteRedirect(
              sourcesLoading: ref.read(sourcesLoadingProvider),
              included: includedCount(),
            ),
            builder: (context, state) =>
                const AllServersGridScreen(kind: LibraryKind.shows),
          ),
          GoRoute(
            path: '/all/search',
            name: 'all_servers_search',
            redirect: (context, state) => allServersRouteRedirect(
              sourcesLoading: ref.read(sourcesLoadingProvider),
              included: includedCount(),
            ),
            builder: (context, state) => const AllServersSearchScreen(),
          ),
          GoRoute(
            path: allServersContinueWatchingLocation,
            name: 'all_servers_continue_watching',
            redirect: (context, state) => allServersRouteRedirect(
              sourcesLoading: ref.read(sourcesLoadingProvider),
              included: includedCount(),
            ),
            builder: (context, state) => const AllServersListingScreen(
              listing: AllServersListing.continueWatching,
            ),
          ),
          GoRoute(
            path: allServersRecentlyAddedLocation,
            name: 'all_servers_recently_added',
            redirect: (context, state) => allServersRouteRedirect(
              sourcesLoading: ref.read(sourcesLoadingProvider),
              included: includedCount(),
            ),
            builder: (context, state) => AllServersListingScreen(
              listing: AllServersListing.recentlyAdded,
              kind: switch (state.uri.queryParameters['kind']) {
                'movies' => LibraryKind.movies,
                'shows' => LibraryKind.shows,
                _ => null,
              },
            ),
          ),
          GoRoute(
            path: allServersFavoritesLocation,
            name: 'all_servers_favorites',
            redirect: (context, state) => allServersRouteRedirect(
              sourcesLoading: ref.read(sourcesLoadingProvider),
              included: includedCount(),
            ),
            builder: (context, state) => const AllServersListingScreen(
              listing: AllServersListing.favorites,
            ),
          ),
          GoRoute(
            path: allServersCollectionsLocation,
            name: 'all_servers_collections',
            redirect: (context, state) => allServersRouteRedirect(
              sourcesLoading: ref.read(sourcesLoadingProvider),
              included: includedCount(),
            ),
            builder: (context, state) => const AllServersCollectionsScreen(),
          ),
          GoRoute(
            path: '/s/:sourceId',
            name: 'source_root',
            redirect: (context, state) => sourceRootRedirect(
              state.pathParameters['sourceId']!,
              ref.read(sourcesProvider),
            ),
            builder: (context, state) => HomeScreen(
              scope: OneServer(SourceId(state.pathParameters['sourceId']!)),
            ),
          ),
          GoRoute(
            path: '/s/:sourceId/library/:libraryId',
            name: 'source_library',
            builder: (context, state) => SourceLibraryScreen(
              library: LibraryRef(
                sourceId: SourceId(state.pathParameters['sourceId']!),
                id: state.pathParameters['libraryId']!,
              ),
            ),
          ),
          sourceCollectionRoute(),
          sourceItemRoute(),
          // Movie and show pages (which seasons and episodes open) sit in the
          // shell too, so the rail stays beside them; only the player is
          // immersive.
          ...sourceDetailRoutes(),
          sourceSearchRoute(),
          for (final (path, name, build) in _sourceListings)
            GoRoute(
              path: '/s/:sourceId/$path',
              name: name,
              builder: (context, state) =>
                  build(SourceId(state.pathParameters['sourceId']!)),
            ),
          GoRoute(
            path: '/s/:sourceId/filter/:filterId',
            name: 'source_filter',
            builder: (context, state) => FilterScreen(
              sourceId: SourceId(state.pathParameters['sourceId']!),
              filterId: state.pathParameters['filterId']!,
            ),
          ),
          GoRoute(path: '/search', name: 'search', builder: _legacyStub),
        ]),
      ),

      // Full-window routes, outside the shell. The unprefixed detail routes
      // below only redirect (see `legacy_routes.dart`).
      GoRoute(
        path: '/settings/devices',
        name: 'devices',
        parentNavigatorKey: rootNavigatorKey,
        builder: _legacyStub,
      ),
      GoRoute(
        path: '/settings/diagnostics',
        name: 'diagnostics',
        parentNavigatorKey: rootNavigatorKey,
        builder: (context, state) => const DiagnosticsScreen(),
      ),
      // Paired devices now live in the Servers & devices hub; old deep links
      // land on its devices section.
      GoRoute(
        path: '/settings/paired-devices',
        name: 'paired_devices',
        parentNavigatorKey: rootNavigatorKey,
        redirect: (_, _) => '/sources/manage?section=devices',
      ),
      GoRoute(
        path: '/collection/:id',
        name: 'collection_detail',
        parentNavigatorKey: rootNavigatorKey,
        builder: _legacyStub,
      ),
      GoRoute(
        path: '/movie/:id',
        name: 'movie_detail',
        parentNavigatorKey: rootNavigatorKey,
        builder: _legacyStub,
      ),
      GoRoute(
        path: '/show/:id',
        name: 'show_detail',
        parentNavigatorKey: rootNavigatorKey,
        builder: _legacyStub,
      ),
      GoRoute(
        path: '/episode/:id',
        name: 'episode_detail',
        parentNavigatorKey: rootNavigatorKey,
        builder: _legacyStub,
      ),
      GoRoute(
        path: '/s/:sourceId/player/:itemId',
        name: 'source_player',
        parentNavigatorKey: rootNavigatorKey,
        builder: sourcePlayerRouteBuilder,
      ),
      // Queue player route for collection playback (must be before /player/:type/:id)
      GoRoute(
        path: '/player/queue',
        name: 'queue_player',
        parentNavigatorKey: rootNavigatorKey,
        builder: (context, state) {
          final itemsParam = state.uri.queryParameters['items'];

          if (itemsParam == null || itemsParam.isEmpty) {
            return Scaffold(
              body: Center(
                child: Column(
                  mainAxisAlignment: MainAxisAlignment.center,
                  children: [
                    const Icon(
                      Icons.error_outline,
                      size: 64,
                      color: Colors.red,
                    ),
                    const SizedBox(height: 16),
                    Text(context.l10n.routerQueueEmpty),
                    const SizedBox(height: 24),
                    ElevatedButton(
                      onPressed: () {
                        if (context.canPop()) {
                          context.pop();
                        } else {
                          context.go('/');
                        }
                      },
                      child: Text(context.l10n.routerGoBack),
                    ),
                  ],
                ),
              ),
            );
          }

          return QueuePlayerScreen(itemsParam: itemsParam);
        },
      ),
      // The pre-instance player route; `appRedirect` moves it under its source.
      GoRoute(
        path: '/player/:type/:id',
        name: 'player',
        parentNavigatorKey: rootNavigatorKey,
        builder: _legacyStub,
      ),
    ],
    errorBuilder: (context, state) => Scaffold(
      body: Center(
        child: Text(context.l10n.routerPageNotFound('${state.uri}')),
      ),
    ),
  );
}

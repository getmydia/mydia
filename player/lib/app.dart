import 'dart:async' show StreamSubscription, unawaited;

import 'package:flutter/foundation.dart' show kIsWeb, defaultTargetPlatform;
import 'package:liquid_glass_lens/liquid_glass_lens.dart';
import 'package:material_ui/material_ui.dart';
import 'package:flutter_riverpod/flutter_riverpod.dart';
import 'package:go_router/go_router.dart';

import 'l10n/l10n.dart';
import 'core/build_channel.dart';
import 'core/app_menu/app_menu_channel.dart';
import 'core/app_menu/now_playing.dart';
import 'core/sources/lock/source_lock_controller.dart';
import 'core/sources/lock/window_privacy.dart';
import 'core/sources/sources_providers.dart';
import 'core/diagnostics/diagnostics_provider.dart';
import 'core/sources/connection/app_foreground.dart';
import 'core/sources/connection/connection_refresh_bus.dart';
import 'core/sources/connection/source_reconnector.dart';
import 'core/layout/tv_canvas.dart';
import 'core/layout/window_chrome_inset.dart';
import 'core/media_session/media_session_bridge.dart';
import 'core/theme/ambient_tint/ambient_tint.dart';
import 'core/settings/locale_setting.dart';
import 'core/theme/app_theme.dart';
import 'core/theme/glass_material.dart';
import 'core/theme/theme_providers.dart';
import 'core/platform/native_tab_bar_channel.dart';
import 'core/window/decoration_layout_source.dart';
import 'core/window/window_frame_state_source.dart';
import 'presentation/widgets/window_chrome/desktop_window_chrome.dart';
import 'presentation/widgets/toast/toast_layer.dart';
import 'presentation/widgets/toast/toaster.dart' show showToast;
import 'core/p2p/media_proxy_factory.dart' show mediaProxyProvider;
import 'core/sources/files/files_providers.dart' show filesCastBridgeProvider;
import 'core/sources/files/smb_native.dart' show smbNativeProvider;
import 'core/providers/providers.dart';
import 'core/cache/resume_gate.dart';
import 'core/cache/watcher_registry.dart';
import 'core/cast/cast_providers.dart';
import 'core/downloads/download_providers.dart';
import 'core/downloads/download_service.dart';
import 'core/auth/device_info_service.dart';
import 'core/remote/ambient_lifecycle.dart';
import 'core/remote/load_content_navigation.dart';
import 'core/remote/node_registration_providers.dart';
import 'core/remote/registration_status.dart';
import 'core/sources/source.dart' show SourceId;
import 'core/remote/remote_control_intent.dart';
import 'core/remote/remote_control_receiver.dart';
import 'core/remote/remote_control_settings.dart';
import 'core/remote/merged_roster.dart';
import 'core/remote/remote_target_controller.dart';
import 'core/router/legacy_routes.dart';
import 'core/router/navigator_keys.dart';
import 'core/router/push_route.dart';
import 'core/scroll/app_scroll_behavior.dart';
import 'presentation/widgets/glass/osd_glass.dart';
import 'presentation/screens/detail/load_content_fetchers.dart';
import 'presentation/screens/settings/dialog/open_settings.dart'
    show routeMenuNavigation, settingsDialogEnabledProvider;
import 'presentation/widgets/cast_mini_controller.dart';

import 'package:player/core/p2p/p2p_service.dart';
import 'package:player/core/player/device_profile_provider.dart'
    show deviceProfileHolderProvider;
import 'package:player/core/p2p/peer_files_client.dart'
    show peerFilesClientProvider;
import 'package:player/core/p2p/peer_files_host.dart'
    show peerFilesHostProvider;
import 'package:player/core/p2p/peer_files_store.dart' show PeerFilesStore;
import 'package:hive_ce/hive.dart' show Hive;
import 'package:player/core/p2p/peer_sync_service.dart'
    show peerSyncServiceProvider;
import 'package:player/core/backup/backup_providers.dart'
    show backupControllerProvider;
import 'package:player/native/lib.dart';

/// Answers one inbound control [request], re-checking the opt-out first.
///
/// [RemoteControlReceiver] itself only knows the paired-device roster, not
/// this device's own opt-out. Re-checking per request is what makes flipping
/// the setting off refuse the very next request, instead of only taking
/// effect after a restart, and it does so without tearing down and rebuilding
/// the subscription.
///
/// Every collaborator arrives as a callback, the same way
/// [pushLoadContentDestination] takes `push`, so this is reachable from a
/// test. That is not stylistic: the startup path that builds the real
/// collaborators awaits `DeviceInfoService.getDeviceName()`, and on Linux
/// that never completes inside `testWidgets`' fake-async zone — verified by
/// probe, where it hangs indefinitely rather than throwing. So no widget test
/// can pump [MyApp] far enough to reach the subscription that calls this, and
/// the recheck would otherwise be untestable. `player_screen.dart` extracts
/// `shouldRestartForSeek` and `applyQualityChoice` for the same reason.
///
/// Nothing escapes: the caller is a stream listener with no error path of its
/// own, so a throw from either callback would surface as an unhandled async
/// error rather than anything a user could act on.
@visibleForTesting
Future<void> handleControlRequest({
  required FlutterInboundControlRequest request,
  required Future<bool> Function() controllableEnabled,
  required Future<void> Function(String, FlutterRemoteControlResponse) respond,
  required Future<void> Function(FlutterInboundControlRequest) handle,
}) async {
  try {
    if (!await controllableEnabled()) {
      await respond(
        request.requestId,
        const FlutterRemoteControlResponse_NotAuthorized(),
      );
      return;
    }
    await handle(request);
  } catch (e, stackTrace) {
    debugPrint('[MyApp] Remote control request handling failed: $e');
    debugPrintStack(stackTrace: stackTrace);
  }
}

/// Decides whether [_MyAppState._initRemoteControlIfEnabled] still needs to
/// run.
///
/// Deliberately not "have we ever attempted" — an opt-out or a transient
/// startup failure (no reachable server yet, a registration error) must stay
/// retryable for the rest of the launch, not just for the first
/// source change. What actually latches this closed is a
/// receiver successfully wired ([succeed]): from then on every further call
/// is a no-op, whether the setting flips off and back on or a source
/// re-emits.
///
/// Extracted as its own class — like [handleControlRequest] above — because
/// `_initRemoteControlIfEnabled` itself cannot be exercised by a widget test
/// (see that method's own dartdoc), but the state-transition bug this class
/// fixes — a single failed or opted-out attempt permanently disabling this
/// device as a target for the rest of the launch — is independent of the
/// untestable collaborators (P2P, GraphQL, Hive, `DeviceInfoService`) and can
/// be pinned down on its own.
@visibleForTesting
class RemoteControlInitGate {
  bool _inFlight = false;
  bool _succeeded = false;

  /// Whether a call should actually do the work, rather than return early.
  bool get shouldAttempt => !_succeeded && !_inFlight;

  /// Call before starting the attempt.
  void begin() => _inFlight = true;

  /// Call once the receiver is actually wired — the only outcome that
  /// should stop future attempts.
  void succeed() => _succeeded = true;

  /// Call when the attempt is over, however it ended (opted out, threw, or
  /// succeeded) — clears [_inFlight] so a later call is not blocked forever
  /// by one that already finished.
  void end() => _inFlight = false;
}

class MyApp extends ConsumerStatefulWidget {
  const MyApp({super.key});

  @override
  ConsumerState<MyApp> createState() => _MyAppState();
}

class _MyAppState extends ConsumerState<MyApp> with WidgetsBindingObserver {
  final ResumeGate _resumeGate = ResumeGate();

  /// Drops [ambientTargetsProvider]'s held connections on a real background
  /// transition and re-sweeps on the way back — see
  /// `core/remote/ambient_lifecycle.dart` for which [AppLifecycleState]
  /// values count and why. `AmbientTargets.onBackground()`
  /// (`core/remote/ambient_targets.dart`) otherwise only ever fires when
  /// `ambientPlayingProvider`'s listener count reaches zero, which does not
  /// happen merely because the OS backgrounded the app — `CastMiniController`
  /// stays mounted and keeps watching it (`presentation/widgets/cast_mini_controller.dart`).
  late final AmbientLifecycleBinding _ambientLifecycle =
      AmbientLifecycleBinding(() => ref.read(ambientTargetsProvider));

  /// Subscribed once here, for the app's whole lifetime, rather than by
  /// whichever screen happens to be mounted: `LoadContent` is the one intent
  /// `RemoteTargetController` cannot hand to a player, because it is what
  /// starts a player in the first place. See
  /// `RemoteTargetController.intents`'s dartdoc.
  StreamSubscription<RemoteControlIntent>? _remoteIntentsSubscription;

  /// Subscribed once [_initRemoteControlIfEnabled] wires up a receiver.
  /// Cancelled before `P2pService.dispose` can close the stream it reads
  /// from, the same ordering `_remoteIntentsSubscription` follows relative to
  /// `RemoteTargetController`.
  StreamSubscription<FlutterInboundControlRequest>? _controlRequestSubscription;

  /// Owns the GTK decoration-layout channel for the app's lifetime. The
  /// chrome reads `.layout`, which starts on a fallback and re-publishes if
  /// the real layout differs.
  late final DecorationLayoutSource _decorationLayout =
      DecorationLayoutSource();

  /// Owns the GTK window-state channel for the app's lifetime, so the chrome
  /// can square its corners when the window is maximized, snapped or
  /// fullscreen. Starts floating and re-publishes once the real state lands.
  late final WindowFrameStateSource _windowFrame = WindowFrameStateSource();

  /// The macOS menu bar and Dock menu's commands. Null off macOS.
  AppMenuCommands? _appMenu;

  @override
  void initState() {
    super.initState();
    WidgetsBinding.instance.addObserver(this);
    // macOS paints the window behind the Flutter view during resizes; keep
    // it on the theme's ground so a resize never flashes the old colour.
    if (!kIsWeb && defaultTargetPlatform == TargetPlatform.macOS) {
      ref.listenManual(
        paletteProvider,
        (_, palette) => unawaited(
          ref
              .read(nativeTabBarChannelProvider)
              .setWindowBackground(palette.background),
        ),
        fireImmediately: true,
      );
    }
    // Network changes make every third-party connection look again.
    ref.read(networkChangeRefreshProvider);
    // Unreachable sources keep being checked until they answer again.
    ref.read(sourceReconnectorProvider);
    // Starts the decoder probe. Building a Mydia client used to be the only
    // thing that did, so with only Jellyfin or Plex sources the profile never
    // resolved and every play advertised the h264-only floor.
    ref.read(deviceProfileHolderProvider);
    _remoteIntentsSubscription = ref
        .read(remoteTargetControllerProvider)
        .intents
        .listen(_handleRemoteIntent);
    // Mirrors playback onto the OS media session (MPRIS on Linux).
    unawaited(ref.read(mediaSessionBridgeProvider).start());
    ref.listenManual<bool>(
      windowSecureProvider,
      (_, secure) => WindowPrivacy.setSecure(secure),
      fireImmediately: true,
    );
    if (appMenuSupported) {
      final router = ref.read(appRouterProvider);
      _appMenu = AppMenuCommands(
        go: (route) => routeMenuNavigation(
          route,
          dialogEnabled: ref.read(settingsDialogEnabledProvider),
          go: router.go,
        ),
        back: () {
          if (router.canPop()) router.pop();
        },
        remote: ref.read(remoteTargetControllerProvider),
        nowPlaying: () => ref.read(nowPlayingPublisherProvider).current,
      )..attach();
    }
    // Applies the Diagnostics choice for the app's lifetime, so continuous log
    // upload runs without the Diagnostics screen being open.
    ref.listenManual(diagnosticsProvider, (_, _) {}, fireImmediately: true);
    // Initialize P2P services
    Future.microtask(() async {
      try {
        await ref.read(p2pServiceProvider).initialize();
        // LocalProxyService is started on-demand when streaming,
        // as it requires a targetPeer parameter
      } catch (e) {
        debugPrint('[MyApp] Failed to initialize P2P: $e');
      }
    });

    // Reattach to a cast session left running by a previous app launch, on
    // builds that can actually cast.
    //
    // Deliberately gated on a stored Mydia account rather than fired at
    // startup. Restoring a cast session before one exists is meaningless
    // anyway: there is no instance to sync progress to or reach.
    //
    // The receiver that answers other devices is not gated on an account: two
    // Files-only players paired with each other have no Mydia server, and
    // each must still answer the other's discovery (`Hello`) request. Only
    // registering the node id needs a Mydia instance, and that is done by
    // `nodeRegistrationsProvider`, not here. Started once at launch, and
    // retried by the listeners below.
    unawaited(_initRemoteControlIfEnabled());
    ref.listenManual<bool>(hasMydiaProvider, (previous, next) {
      if (!next) return;
      _restoreCastSession();
      unawaited(_initRemoteControlIfEnabled());
    }, fireImmediately: true);

    // Enabling the setting after a launch that started opted out — or after
    // a launch where startup itself failed (no reachable server yet, a
    // registration error) — must not need a restart:
    // `_initRemoteControlIfEnabled` no-ops once a receiver is actually
    // wired (see `RemoteControlInitGate`), so re-invoking it here on every
    // change is safe, and is what makes the settings switch take effect for
    // the rest of this launch instead of only the next one.
    ref.listenManual<AsyncValue<bool>>(remoteControlEnabledProvider, (
      previous,
      next,
    ) {
      if (next.value != true) return;
      unawaited(_initRemoteControlIfEnabled());
    });

    // The receiver still needs a GraphQL client and a live host, and the first
    // attempt above can run before either exists. Registration succeeding is
    // proof that both are now present, so it is the right moment to try again.
    // `_initRemoteControlIfEnabled` no-ops once a receiver is wired, so this
    // costs nothing in the common case where the first attempt worked.
    ref.listenManual<Map<SourceId, RegistrationStatus>>(
      nodeRegistrationsProvider,
      (previous, next) {
        if (!next.values.any((s) => s is RegistrationSucceeded)) return;
        unawaited(_initRemoteControlIfEnabled());
      },
      fireImmediately: true,
    );

    // Initialize P2P peer sync service alongside node registrations. The
    // files host starts once sync has read the group secret, so its first
    // allowlist push already names the members. The client starts only once
    // sync started cleanly: before that it would see no members, and it
    // fetches nothing without the group secret. The web player neither lends
    // nor borrows files.
    final peerSync = ref.read(peerSyncServiceProvider).start();
    unawaited(peerSync);
    if (!kIsWeb) {
      final peerFiles = ref.read(peerFilesHostProvider);
      // A failed sync start reports itself above; the host starts anyway.
      unawaited(peerSync.catchError((_) {}).then((_) => peerFiles.start()));
      // The copies live in a box opened with the files library boxes; when
      // those failed to open there is nowhere to keep them.
      if (Hive.isBoxOpen(PeerFilesStore.boxName)) {
        final peerFilesClient = ref.read(peerFilesClientProvider);
        unawaited(
          peerSync.then<void>(
            (_) => peerFilesClient.start(),
            onError: (Object _) {},
          ),
        );
      }
      // The backup polls after p2p syncs, so its active store starts after
      // them. Its start never throws: failures land in the store's status.
      final backup = ref.read(backupControllerProvider);
      unawaited(peerSync.catchError((_) {}).then((_) => backup.start()));
    }

    // Fire and forget: the source starts on its fallback layout, so the
    // chrome renders correctly before this completes and simply re-renders
    // if the real layout differs.
    unawaited(_decorationLayout.load());
    unawaited(_windowFrame.load());
  }

  /// Whether a restore has already been attempted this launch. The
  /// `hasMydiaProvider` listener can fire again (a Mydia server added later)
  /// and restoring is a once-per-launch action.
  bool _castRestoreAttempted = false;

  Future<void> _restoreCastSession() async {
    if (_castRestoreAttempted) return;
    if (!ref.read(castCapabilitiesProvider).any) return;
    _castRestoreAttempted = true;

    try {
      // The persisted record's decode reads `legacyMydiaSourceIdProvider`,
      // which needs this id. Restoring before it resolves would drop a
      // pre-upgrade record on first launch. A failed read must not block the
      // restore: it only costs that migration fallback.
      await legacyInstanceIdResolved(ref);
      if (!mounted) return;
      final manager = await ref.read(castSessionManagerProvider.future);
      if (!mounted) return;
      await manager.restoreSession();
    } catch (e) {
      debugPrint('[MyApp] Failed to restore cast session: $e');
    }
  }

  /// Whether the controllable-device startup path still needs to run. Not a
  /// once-per-launch flag: the `hasMydiaProvider` listener can fire again
  /// (a Mydia server added after startup) and [remoteControlEnabledProvider]
  /// can flip from off to on mid-launch, and either must be able to retry an
  /// opt-out or a transient failure.
  /// What actually stops wiring a second receiver onto
  /// [P2pService.onControlRequest] is [RemoteControlInitGate.succeed] —
  /// once one attempt actually wires [_controlRequestSubscription], every
  /// later call is a no-op.
  final _remoteControlInitGate = RemoteControlInitGate();

  /// Starts the iroh host if it is not already running, registers this
  /// device's node ID with the server, and wires up a [RemoteControlReceiver]
  /// so inbound requests get answered — all only when
  /// [RemoteControlSettings.controllableEnabled] says this device should be
  /// reachable.
  ///
  /// `p2pServiceProvider.initialize()` may already be running by the time
  /// this reaches it — the unconditional call in [initState] starts it
  /// purely so this device can dial its own paired server, independent of
  /// whether it opts in to being a target — but `initialize()` is idempotent,
  /// so calling it again here is always safe and is what actually starts the
  /// host on a build where that unconditional call hasn't run yet (e.g. a
  /// fresh pairing that lands here before the microtask above resolves).
  Future<void> _initRemoteControlIfEnabled() async {
    if (!_remoteControlInitGate.shouldAttempt) return;
    _remoteControlInitGate.begin();

    try {
      final settings = await ref.read(remoteControlSettingsProvider.future);
      if (!await settings.controllableEnabled()) {
        debugPrint('[MyApp] Remote control opted out, not advertising');
        return;
      }

      final p2pService = ref.read(p2pServiceProvider);
      await p2pService.initialize();

      // Registration deliberately does not happen here any more. It is an
      // invariant maintained by `nodeRegistrationsProvider`, not a startup
      // step: doing it inline meant a node id or GraphQL client that had not
      // arrived yet left this device unregistered, and therefore invisible to
      // every other device, for the rest of the session.
      final targetController = ref.read(remoteTargetControllerProvider);
      final receiver = RemoteControlReceiver(
        // Any instance's device may drive this one. Read per request, so an
        // instance added later is covered without rewiring.
        roster: CurrentDeviceRoster(() => ref.read(mergedRosterProvider)),
        targetName: await DeviceInfoService().getDeviceName(),
        snapshotSource: targetController.snapshot,
        onIntent: (intent, peer) => unawaited(
          routeRemoteIntent(
            intent,
            peer,
            instancesOf: ref.read(mergedRosterProvider).instancesOf,
            submit: targetController.submit,
          ),
        ),
        respond: p2pService.respondToControl,
      );

      _controlRequestSubscription = p2pService.onControlRequest.listen(
        (request) => unawaited(
          handleControlRequest(
            request: request,
            controllableEnabled: settings.controllableEnabled,
            respond: p2pService.respondToControl,
            handle: receiver.handle,
          ),
        ),
      );
      _remoteControlInitGate.succeed();
    } catch (e) {
      // Matches `_restoreCastSession`'s catch: a startup gate that a device
      // with no reachable server, no auth, or (in tests) no initialized Hive
      // simply skips, same as opting out. Not latched via
      // `RemoteControlInitGate.succeed` — a later retry (re-auth, or the
      // setting itself flipping on) must be able to try again.
      debugPrint('[MyApp] Failed to start remote control: $e');
    } finally {
      _remoteControlInitGate.end();
    }
  }

  @override
  void dispose() {
    _appMenu?.detach();
    _decorationLayout.dispose();
    _windowFrame.dispose();
    WidgetsBinding.instance.removeObserver(this);
    _remoteIntentsSubscription?.cancel();
    _controlRequestSubscription?.cancel();
    super.dispose();
  }

  /// The only intent `RemoteTargetController` ever puts on [Stream]
  /// `intents` is `LoadContentIntent` — everything else goes straight to a
  /// mounted player, if any — but the match is written out rather than
  /// assumed, since a bare cast would silently misbehave if that ever
  /// changed.
  void _handleRemoteIntent(RemoteControlIntent intent) {
    if (intent is! LoadContentIntent) return;

    final context = rootNavigatorKey.currentContext;
    if (context == null) {
      debugPrint(
        '[MyApp] Remote LoadContent arrived before the router mounted',
      );
      return;
    }

    unawaited(_pushLoadContent(context, intent));
  }

  /// Resolves [intent] to a playable file and pushes the player already
  /// playing it, falling back to the detail screen — the same "no file
  /// chosen yet" fallback every other entry point in this app takes (see
  /// a Continue Watching tap) — when nothing resolves.
  ///
  /// The item is read from the instance the command arrived through
  /// ([LoadContentIntent.via]); one with no such instance pushes nothing.
  ///
  /// `router` is read from [context] before the only
  /// `await` in this method, never after: this device could navigate away
  /// or tear down while [pushLoadContentDestination] runs, and neither
  /// `context` nor anything derived from it would be safe to touch once
  /// that has happened. The whole body is wrapped in `try`/`catch` on top of
  /// [resolveLoadContentRoute]'s own — this runs off an inbound network
  /// command with no caller able to catch an escaping exception, so nothing
  /// here may ever throw, not even a `push` on a torn-down router.
  Future<void> _pushLoadContent(
    BuildContext context,
    LoadContentIntent intent,
  ) async {
    try {
      final router = GoRouter.of(context);
      final screenWidth = MediaQuery.sizeOf(context).width;

      await pushLoadContentDestination(
        intent,
        screenWidth: screenWidth,
        fetch: (itemRef) => fetchLoadContentItem(ref, itemRef),
        push: (path) {
          if (!mounted) return;
          // Nothing opens over a player or an open form; say so instead.
          final outcome = pushRouteSafely(router, path);
          if (!context.mounted) return;
          final message = context.l10n.pushOutcomeMessage(outcome);
          if (message != null) showToast(context, message);
        },
      );
    } catch (error, stackTrace) {
      debugPrint('[MyApp] Remote LoadContent handling failed: $error');
      debugPrintStack(stackTrace: stackTrace);
    }
  }

  @override
  void didChangeAppLifecycleState(AppLifecycleState state) {
    ref.read(sourceLockProvider.notifier).onLifecycle(state);
    ref.read(appForegroundProvider).onLifecycle(state);
    if (state == AppLifecycleState.resumed) {
      ref
          .read(connectionRefreshBusProvider)
          .ping(ConnectionRefreshReason.resume);
      // iOS reclaims a suspended app's listening sockets, which leaves the
      // media proxy refusing every request while believing it still serves.
      // A proxy that cannot bind at all throws; the player's own reopen path
      // surfaces that, so here it is only logged.
      ref
          .read(mediaProxyProvider)
          .healListener()
          .then<void>(
            (_) {},
            onError: (Object e) =>
                debugPrint('[MyApp] Media proxy heal failed: $e'),
          );
      // The SMB loopback listener is reclaimed the same way. Its heals reach
      // the player through `SmbNative.heals`. Web has no SMB native.
      if (!kIsWeb) {
        ref
            .read(smbNativeProvider)
            .healListener()
            .then<void>(
              (_) {},
              onError: (Object e) =>
                  debugPrint('[MyApp] SMB listener heal failed: $e'),
            );
      }
      ref
          .read(filesCastBridgeProvider)
          .healListener()
          .then<void>(
            (_) {},
            onError: (Object e) =>
                debugPrint('[MyApp] Files cast bridge heal failed: $e'),
          );
    }
    _ambientLifecycle.handle(state);
    // Send what is waiting before the OS suspends the app.
    if (state == AppLifecycleState.paused ||
        state == AppLifecycleState.hidden) {
      final uploader = ref.read(logUploaderProvider);
      if (uploader != null) unawaited(uploader.flushNow());
    }
    // The active backup store uploads what waits on its debounce before the
    // OS suspends the app, and reads what other devices uploaded on return.
    if (!kIsWeb) {
      if (state == AppLifecycleState.paused) {
        unawaited(ref.read(backupControllerProvider).flush());
      } else if (state == AppLifecycleState.resumed) {
        unawaited(ref.read(backupControllerProvider).poll());
      }
    }
    if (applyAppLifecycleState(_resumeGate, state, DateTime.now())) {
      // Live screens refetch now; dormant ones become cold for their next
      // mount. Fire-and-forget: a lifecycle callback cannot await, so any
      // failure is caught here rather than becoming an unhandled rejection.
      unawaited(_invalidateOnResume());
    }
  }

  Future<void> _invalidateOnResume() async {
    try {
      await ref.read(invalidatorProvider).invalidateAll();
    } catch (e) {
      debugPrint('[MyApp] Resume invalidation failed: $e');
    }

    // iOS suspends the app, which kills the download loops while their database
    // rows still read as active. Coming back to the foreground is the moment to
    // pick those up.
    if (!isDownloadSupported) return;
    try {
      final downloads = await ref.read(downloadManagerProvider.future);
      await downloads.recoverStuckDownloads();
    } catch (e) {
      debugPrint('[MyApp] Download recovery on resume failed: $e');
    }
  }

  @override
  Widget build(BuildContext context) {
    final theme = AppTheme.build(
      ref.watch(paletteProvider),
      liquid: ref.watch(glassMaterialSettingProvider) == GlassMaterial.liquid,
    );
    final locale = ref.watch(localeSettingProvider);
    // Show loading screen while the stored sources are loading
    if (ref.watch(sourcesLoadingProvider)) {
      debugPrint('[MyApp] Showing loading screen');
      return MaterialApp(
        title: BuildChannel.current.appName,
        debugShowCheckedModeBanner: false,
        scrollBehavior: const AppScrollBehavior(),
        theme: theme,
        locale: locale,
        localizationsDelegates: appLocalizationsDelegates,
        supportedLocales: AppLocalizations.supportedLocales,
        localeListResolutionCallback: resolveAppLocale,
        home: Scaffold(
          body: Center(
            child: Column(
              mainAxisAlignment: MainAxisAlignment.center,
              children: [
                const CircularProgressIndicator(),
                const SizedBox(height: 16),
                Builder(
                  builder: (context) => Text(
                    context.l10n.appLoading,
                    style: const TextStyle(color: Colors.white),
                  ),
                ),
              ],
            ),
          ),
        ),
      );
    }

    debugPrint('[MyApp] Sources ready, showing router');

    final router = ref.watch(appRouterProvider);

    return MaterialApp.router(
      title: BuildChannel.current.appName,
      debugShowCheckedModeBanner: false,
      scrollBehavior: const AppScrollBehavior(),
      theme: theme,
      locale: locale,
      localizationsDelegates: appLocalizationsDelegates,
      supportedLocales: AppLocalizations.supportedLocales,
      localeListResolutionCallback: resolveAppLocale,
      routerConfig: router,
      // Float the cast mini controller above every route. `CastBarLayer`
      // documents what mounting it out here costs the bar.
      //
      // `ToastLayer` wraps the cast bar so toasts render above it, above
      // every route and dialog, and outlive the route that showed them. It
      // sits inside `WindowChromeInset` for the same reason the bar does.
      //
      // `ShellAmbientTint` sits above the toasts and the cast bar so they
      // share the shell's tint.
      //
      // `WindowChromeInset` wraps both rather than the reverse: the cast bar
      // is itself a route-level overlay, so it has to sit inside the reserved
      // window chrome like everything else.
      //
      // `DesktopWindowChrome` wraps `WindowChromeInset` rather than the
      // reverse: the buttons and drag band are positioned against the raw
      // window edge, so they must NOT be pushed down by the very inset that
      // exists to reserve room for them.
      //
      // `GlassAccessibilityHost` (liquid_glass_lens, which reads the flags
      // over its own plugin channel) sits outermost inside `TvCanvas` so
      // every surface, including the window chrome, sees the glass
      // accessibility flags. `OsdGlassHost` sits below it to read them.
      builder: (context, child) => TvCanvas(
        child: GlassAccessibilityHost(
          child: OsdGlassHost(
            child: DesktopWindowChrome(
              layout: _decorationLayout.layout,
              frameState: _windowFrame.state,
              child: WindowChromeInset(
                decorationLayout: _decorationLayout.layout,
                child: ShellAmbientTint(
                  child: ToastLayer(
                    child: CastBarLayer(
                      child: child ?? const SizedBox.shrink(),
                    ),
                  ),
                ),
              ),
            ),
          ),
        ),
      ),
    );
  }
}

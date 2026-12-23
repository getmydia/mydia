import 'dart:async';

import 'package:flutter/foundation.dart';
import 'package:liquid_glass_lens/liquid_glass_lens.dart';
import 'package:material_ui/material_ui.dart';
import 'package:flutter_riverpod/flutter_riverpod.dart';
import 'package:hive_ce/hive.dart' show Hive;
import 'package:http/http.dart' as http;
import 'package:media_kit/media_kit.dart';

import 'app.dart';
import 'core/auth/auth_storage.dart';
import 'core/auth/device_info_service.dart';
import 'core/backup/backup_meta_store.dart';
import 'core/crash_reporting/crash_app_context.dart';
import 'core/cast/cast_session_store.dart';
import 'core/downloads/download_service.dart';
import 'core/migration/hive_legacy_data_rewriter.dart';
import 'core/migration/legacy_mydia_migration.dart';
import 'core/migration/legacy_storage_purge.dart';
import 'core/playback/playback_progress_store.dart';
import 'core/config/web_config.dart';
import 'core/sources/files/files_providers.dart';
import 'core/sources/mydia/web_config_account.dart';
import 'core/sources/store/source_secrets.dart';
import 'core/sources/store/source_store.dart';
import 'core/crash_reporting/crash_report.dart';
import 'core/crash_reporting/crash_reporter.dart';
import 'core/crash_reporting/crash_reporter_provider.dart';

import 'package:flutter/services.dart';

import 'core/diagnostics/diagnostics_provider.dart';
import 'core/diagnostics/diagnostics_settings.dart';
import 'core/cache/fetch_log.dart';
import 'core/logging/log_platform.dart';
import 'core/logging/log_sink.dart';
import 'core/logging/log_store.dart';
import 'core/logging/log_uploader.dart';
import 'core/platform/native_tab_bar_support.dart';
import 'core/focus/focus_memory.dart';
import 'core/player/input_capabilities.dart';
import 'core/player/platform_features.dart';
import 'core/player/player_exit_guard.dart';
import 'core/player/subtitle_language_prefs.dart';
import 'core/player/video_scaling.dart';
import 'core/navigation/sidebar_layout_providers.dart';
import 'core/relay/relay_api_client.dart' show metadataRelayBaseUrl;
import 'core/sources/cache/source_cache.dart';
import 'core/storage/app_hive.dart';
import 'core/window/desktop_window.dart';
import 'core/startup/startup_error_app.dart';
import 'core/startup/startup_gate.dart';
import 'core/startup/startup_init.dart';
import 'core/startup/startup_timeline.dart';

import 'package:flutter_rust_bridge/flutter_rust_bridge_for_generated.dart'
    show ExternalLibraryLoaderConfig, loadExternalLibrary;
import 'package:player/native/frb_generated.dart';

/// Whether this web build ships the p2p wasm module under `web/pkg/`.
///
/// Only `tool/build_web.sh` produces that module, and only the public player
/// at web.mydia.dev is built through it. The bundle a Mydia instance serves at
/// `/player` is same-origin with its own server and talks to it over plain
/// HTTP, so it has never carried the module and does not need to.
///
/// This has to be decided at build time rather than probed at runtime.
/// flutter_rust_bridge's web loader appends a `<script>` for the module and
/// awaits its `load` event with no error path, so a module that is not there
/// does not throw. It hangs, and `_startApp` would never reach `runApp`.
const kWebP2pEnabled = bool.fromEnvironment('MYDIA_WEB_P2P');

/// Directory of the p2p wasm module, relative to the page, with its slash.
///
/// `tool/build_web.sh` names it after the module's contents. The module is a
/// script and a `.wasm` file that only work with their exact counterpart, and
/// web.mydia.dev lets browsers keep scripts for hours but not `.wasm` files.
/// At a fixed path, a browser that visited shortly before a deploy pairs the
/// old script with the new wasm and startup dies with a `LinkError`.
const _webP2pModuleDir = String.fromEnvironment(
  'MYDIA_WEB_P2P_DIR',
  defaultValue: 'pkg/',
);

Future<void> _initRust() async {
  const defaults = RustLib.kDefaultExternalLibraryLoaderConfig;
  await RustLib.init(
    externalLibrary: kIsWeb
        ? await loadExternalLibrary(
            ExternalLibraryLoaderConfig(
              stem: defaults.stem,
              ioDirectory: defaults.ioDirectory,
              webPrefix: _webP2pModuleDir,
              wasmBindgenName: defaults.wasmBindgenName,
            ),
          )
        : null,
  );
}

/// Ceiling on `RustLib.init()`, so `_startApp` cannot stall forever.
///
/// [kWebP2pEnabled] keeps a build that never had the module from reaching the
/// loader at all. This covers the other half: a build that expects the module
/// and does not find it at runtime, through deploy skew, a wrong base href, a
/// partial upload or a bad cache. The loader has no error path, so a 404 there
/// is an await that never returns, and `_startApp`'s promise to call `runApp`
/// exactly once on every path would be broken on precisely the public build
/// this exists to enable.
///
/// A minute is a ceiling, not a latency budget. The failure it guards resolves
/// in milliseconds, so nothing correct is ever waiting on it. What has to fit
/// underneath is a cold fetch and instantiation of a ~5 MB module on a poor
/// connection, and the bundle's own `main.dart.js` is comparable in size and
/// has already loaded by the time this runs, so the connection has proved
/// itself. Timing out lands in the same catch as any other init failure, and
/// on a build that ships the module that is fatal: see `_startApp`.
const _rustInitTimeout = Duration(seconds: 60);

void main() async {
  // Starts the cold-start timeline's stopwatch. First statement, so every
  // later mark is relative to the true beginning of startup.
  StartupTimeline.app.mark('main');

  // Records every debugPrint for the local log files and, when the user
  // shares them, the relay. First, so nothing logged at startup is missed.
  // See core/logging/log_sink.dart.
  final logSink = kIsWeb ? null : LogSink.install();

  // Presents and logs every Flutter framework error, as this spot always has,
  // and reports it to the relay once the user opts in. See
  // core/crash_reporting/crash_reporter.dart.
  final crashReporter = CrashReporter.production()..install();

  // Not awaited: the zone's error handler below owns every error from the
  // guarded body, and the returned future would never carry one out.
  unawaited(
    runZonedGuarded(
      () async {
        WidgetsFlutterBinding.ensureInitialized();

        // Disposes any playing player before the app quits; without it the
        // engine frees media_kit's mpv callback first and mpv crashes on
        // its own thread. See core/player/player_exit_guard.dart.
        // Registers itself with the binding for the life of the app.
        AppLifecycleListener(
          onExitRequested: PlayerExitGuard.instance.onExitRequested,
        );

        // Register the bundled Inter and Outfit fonts' licenses. Deliberately out here
        // rather than in `_startApp`: `addLicense` only stores the callback,
        // and the `rootBundle` read inside it does not run until someone opens
        // the licenses page. There is no startup step to fail, so it needs
        // none of `_startApp`'s degraded-mode handling.
        LicenseRegistry.addLicense(() async* {
          final license = await rootBundle.loadString(
            'assets/fonts/Inter-LICENSE.txt',
          );
          yield LicenseEntryWithLineBreaks(<String>['Inter'], license);
          final outfit = await rootBundle.loadString(
            'assets/fonts/Outfit-LICENSE.txt',
          );
          yield LicenseEntryWithLineBreaks(<String>['Outfit'], outfit);
          // Apache-2.0 components inside the macOS video-hdr libmpv build,
          // which only the macOS app ships.
          if (PlatformFeatures.isMacOS) {
            final apache = await rootBundle.loadString(
              'assets/licenses/apache-2.0.txt',
            );
            yield LicenseEntryWithLineBreaks(<String>[
              'MoltenVK',
              'shaderc',
              'SPIRV-Tools',
              'SPIRV-Cross',
            ], apache);
          }
        });

        await _startApp(crashReporter, logSink);
      },
      (error, stack) {
        // `_startApp` guarantees `runApp` has already run by the time control
        // reaches here, falling back to a startup-error screen along the way
        // if a step failed fatally. This handler only logs and reports
        // whatever slips through afterwards (e.g. an error from deep inside a
        // running widget tree). It must never again be the sole handler of a
        // fatal startup failure, silently leaving the window black.
        debugPrint('Caught error: $error');
        debugPrint('Stack trace: $stack');
        logSink?.recordError(error, stack);
        unawaited(
          crashReporter.report(error, stack, capture: CrashCapture.zone),
        );
      },
    ),
  );
}

/// Moves the single-server sign-in into an ordinary account. Opens the same
/// boxes the providers do; Hive hands back the already-open box.
Future<void> _migrateLegacyMydia(
  SourceCache cache,
  DownloadDatabase? downloads,
) async {
  final store = await HiveSourceStore.open();
  final progressBox = await Hive.openBox<Map<dynamic, dynamic>>(
    HivePlaybackProgressStore.boxName,
  );
  final castBox = await Hive.openBox<Map<dynamic, dynamic>>(
    HiveCastSessionStore.boxName,
  );
  // The serving instance re-injects a fresh token on every load.
  final webConfig = kIsWeb ? getWebConfig() : null;
  Future<void> migrate() async {
    await migrateLegacyMydia(
      LegacyMydiaMigrationDeps(
        legacy: getAuthStorage(),
        store: store,
        secrets: SourceSecrets(getAuthStorage()),
        rewrite: HiveLegacyDataRewriter(
          downloads: downloads,
          progress: HivePlaybackProgressStore(progressBox),
          store: store,
          cache: cache,
          castSession: HiveCastSessionStore(castBox),
        ),
      ),
    );
    // Only reached when the migration did not throw. Never throws itself.
    await purgeLegacyMydiaStorage(
      storage: getAuthStorage(),
      store: store,
      deleteBox: Hive.deleteBoxFromDisk,
    );
  }

  if (webConfig == null) {
    await migrate();
    return;
  }
  await migrateThenSeed(
    migrate,
    () => upsertWebConfigAccount(
      store,
      SourceSecrets(getAuthStorage()),
      webConfig,
    ),
  );
}

/// Hands `runApp` a [StartupGate] immediately, so the first frame is a
/// splash rather than a black window, and runs the rest of startup behind it.
///
/// Invariant: `runApp` is called exactly once, here. Every failure path the
/// old sequential version reached through its own `runApp` call is now a
/// child the gate swaps in. See `core/startup/startup_init.dart` for which
/// steps run concurrently and why.
Future<void> _startApp(CrashReporter crashReporter, LogSink? logSink) async {
  final timeline = StartupTimeline.app;

  // Point the log sink at its files first. Not awaited: the sink buffers its
  // first records in memory until the store attaches, so opening the files
  // can overlap the rest of startup. Never throws; see _attachLogStore.
  final logStoreFuture = _attachLogStore(logSink);
  LogStore? logStore;

  // Initialize media_kit for video playback. Best-effort and synchronous.
  try {
    MediaKit.ensureInitialized();
  } catch (e, st) {
    debugPrint('[MediaKit] Failed to initialize: $e');
    debugPrint('Stack trace: $st');
  }

  // Stays ahead of `runApp`: it restores window geometry, which has to be in
  // place before the first frame paints. A no-op off desktop, and it never
  // throws. `initAppHive` is memoized, so its Hive init is shared with the
  // cache step below.
  await initDesktopWindow();
  timeline.mark('desktop_window');

  // One instance for the init step and the migration, which reads its boxes.
  final downloadDb = isDownloadSupported ? getDownloadDatabase() : null;

  final startup =
      runStartup(
        StartupSteps(
          rustInit: (!kIsWeb || kWebP2pEnabled)
              ? () => _initRust().timeout(_rustInitTimeout)
              : null,
          // Both are one-shot platform probes read synchronously in `build`
          // afterwards, so they share the step. Neither throws.
          inputCapabilities: () async {
            await Future.wait<void>([
              InputCapabilities.initialize(),
              NativeTabBarSupport.initialize(),
              LiquidGlassSupport.initialize(),
            ]);
            // Needs the tier answer above; counts the presses that decide
            // whether a page may still move focus to its landing region.
            FocusMemory.listenForPresses();
          },
          hiveCache: () async {
            // `initAppHive` sets the Hive base path itself, because
            // `initHiveForFlutter` hard-wires it to the user's Documents folder.
            // See `core/storage/app_hive.dart`.
            await initAppHive();
            // The player's two static preference facades only use these once
            // open. Neither throws; a failure costs the feature its memory.
            await VideoScalingPrefs.open();
            await SubtitleLanguagePrefs.open();
            // Files sources build synchronously over these. A failure leaves
            // files libraries unusable, never the rest of the app.
            if (!kIsWeb) {
              try {
                await openFilesLibraryBoxes();
              } catch (e) {
                debugPrint('[Startup] Files library boxes failed to open: $e');
              }
              // Never throws; the backup falls back to memory without it.
              await openBackupMetaBox();
            }
          },
          fetchLog: HiveFetchLog.open,
          sourceCache: HiveSourceCache.open,
          downloadDb: downloadDb?.initialize,
          legacyMigration: (cache) => _migrateLegacyMydia(cache, downloadDb),
          sidebarLayoutStore: () async {
            final container = ProviderContainer();
            try {
              return await container.read(
                sidebarLayoutStoreAsyncProvider.future,
              );
            } finally {
              container.dispose();
            }
          },
        ),
        timeline: timeline,
      ).then((outcome) async {
        logStore = await logStoreFuture;
        return outcome;
      });

  runApp(
    StartupGate(
      startup: startup,
      buildApp: (ready) => ProviderScope(
        overrides: [
          crashReporterProvider.overrideWithValue(crashReporter),
          fetchLogProvider.overrideWithValue(ready.fetchLog),
          sourceCacheProvider.overrideWithValue(ready.sourceCache),
          sidebarLayoutStoreProvider.overrideWithValue(
            ready.sidebarLayoutStore,
          ),
          logUploaderProvider.overrideWithValue(
            _buildLogUploader(logSink, logStore),
          ),
        ],
        child: const MyApp(),
      ),
      buildFailure: (failure) => switch (failure) {
        StartupRustFailed(:final error, :final stackTrace) =>
          StartupErrorApp.generic(
            error,
            report: crashReporter.reportStartupFailure(error, stackTrace),
          ),
        StartupFailed(:final error, :final stackTrace) =>
          StartupErrorApp.generic(
            error,
            report: crashReporter.reportStartupFailure(error, stackTrace),
          ),
        StartupAlreadyRunning(:final error) => StartupErrorApp.alreadyRunning(
          error,
        ),
        StartupReady() => throw StateError('unreachable'),
      },
    ),
  );

  WidgetsBinding.instance.addPostFrameCallback((_) {
    timeline.mark('first_frame');
  });
}

/// Opens the on-disk log and points [sink] at it.
///
/// Never throws: logs are diagnostics, never a reason to fail startup. Null
/// when there is no sink (web) or the store could not be opened, in which case
/// the sink keeps its first [LogSink.maxPending] records in memory and drops
/// the rest.
Future<LogStore?> _attachLogStore(LogSink? sink) async {
  if (sink == null) return null;
  try {
    final store = await openLogStore(
      sessionId: sink.sessionId,
      onDisabled: (reason) =>
          sink.consoleOnly('[LogStore] Disk logging stopped: $reason'),
    );
    if (store == null) return null;
    sink.attach(store);
    unawaited(_recordSession(sink));
    return store;
  } catch (e) {
    debugPrint('[LogSink] Could not open the log store: $e');
    return null;
  }
}

/// The `Session` record every launch starts with.
Future<void> _recordSession(LogSink sink) async {
  try {
    final context = await loadCrashAppContext();
    final deviceName = await DeviceInfoService().getDeviceName();
    sink.recordSession({
      'version': context.version,
      'build': context.buildNumber,
      'platform': context.platform,
      'os': context.osVersion,
      'device': deviceName,
    });
  } catch (e) {
    debugPrint('[LogSink] Could not describe the session: $e');
  }
}

/// The uploader behind the Diagnostics log switch, or null without a log store.
LogUploader? _buildLogUploader(LogSink? sink, LogStore? store) {
  if (sink == null || store == null) return null;
  final settings = DiagnosticsSettings();
  LogUploadMeta? meta;
  return LogUploader(
    client: http.Client(),
    endpoint: Uri.parse('$metadataRelayBaseUrl/player-logs'),
    store: store,
    sessionId: sink.sessionId,
    compress: gzipBytes,
    loadMeta: () async => meta ??= await _describeInstall(settings),
  );
}

Future<LogUploadMeta> _describeInstall(DiagnosticsSettings settings) async {
  final context = await loadCrashAppContext();
  return LogUploadMeta(
    deviceId: await settings.deviceId(),
    deviceName: await DeviceInfoService().getDeviceName(),
    platform: context.platform,
    osVersion: context.osVersion,
    appVersion: context.version,
    build: context.buildNumber,
  );
}

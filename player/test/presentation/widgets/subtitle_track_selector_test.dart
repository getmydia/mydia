import 'dart:async';

import 'package:flutter/foundation.dart' show ValueListenable;
import 'package:material_ui/material_ui.dart';
import 'package:flutter_riverpod/flutter_riverpod.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:hive_ce_flutter/hive_flutter.dart';
import 'package:player/presentation/widgets/glass_surface.dart';
import 'package:player/l10n/gen/app_localizations.dart';
import 'package:player/core/player/subtitle_language_prefs.dart';
import 'package:player/core/settings/settings_providers.dart';
import 'package:player/core/settings/settings_service.dart';
import 'package:player/core/theme/palette.dart';
import 'package:player/domain/models/subtitle_candidate.dart';
import 'package:player/domain/models/subtitle_track.dart';
import 'package:player/presentation/widgets/subtitle_search_results.dart';
import 'package:player/presentation/widgets/subtitle_track_selector.dart';

import '../../test_utils/in_memory_subtitle_prefs.dart';
import '../../test_utils/mock_auth_storage.dart';
import '../../test_utils/osd_contrast.dart';

const _existing = SubtitleTrack(
  id: 'uuid-1',
  language: 'eng',
  title: 'English',
  format: 'vtt',
  embedded: false,
  content: 'WEBVTT\n',
);

const _candidate = SubtitleCandidate(
  token: 'signed-token',
  language: 'en',
  releaseName: 'Movie.2020.1080p.BluRay.srt',
  format: 'srt',
  rating: 8.5,
  downloadCount: 4200,
  hearingImpaired: false,
  hashMatch: true,
  score: 180,
  providerName: 'Mydia Relay',
);

const _hiCandidate = SubtitleCandidate(
  token: 'hi-token',
  language: 'es',
  releaseName: 'Movie.2020.HI.srt',
  format: 'srt',
  hearingImpaired: true,
  hashMatch: false,
  score: 90,
  providerName: 'OpenSubtitles',
);

const _quotaProvider = SubtitleProviderStatus(
  name: 'OpenSubtitles',
  quotaRemaining: 42,
  quotaTotal: 50,
);

const _downloaded = SubtitleTrack(
  id: 'uuid-new',
  language: 'en',
  title: 'English (External)',
  format: 'srt',
  embedded: false,
  content: 'WEBVTT\n',
);

Widget _host({
  required Future<SubtitleSearchOutcome> Function(List<String>) onSearch,
  required Future<SubtitleTrack> Function(SubtitleCandidate) onDownload,
  // Defaults to the one-track list every existing test in this file assumes.
  // Pass `const []` to exercise the empty state.
  List<SubtitleTrack> tracks = const [_existing],
  ValueChanged<SubtitleTrackSelection>? capture,
  ValueListenable<int?>? subtitleDelayMs,
  // True by default: most tests in this file that do pass a non-null
  // [subtitleDelayMs] are not about Save gating specifically, and the
  // pre-gating behaviour (Save always offered once a track is selected) is
  // the right default to keep those unaffected.
  bool canSaveDelay = true,
  Future<void> Function(int deltaMs)? onNudgeSubtitleDelay,
  Future<void> Function()? onResetSubtitleDelay,
  Future<void> Function()? onSaveSubtitleDelay,
  MockAuthStorage? settingsStorage,
}) {
  return ProviderScope(
    overrides: [
      coreSettingsServiceProvider.overrideWithValue(
        SettingsService(storage: settingsStorage ?? MockAuthStorage()),
      ),
    ],
    child: MaterialApp(
      localizationsDelegates: AppLocalizations.localizationsDelegates,
      supportedLocales: AppLocalizations.supportedLocales,
      home: Scaffold(
        body: Builder(
          builder: (context) => ElevatedButton(
            onPressed: () async {
              final result = await showSubtitleTrackSelector(
                context,
                tracks,
                null,
                onSearch: onSearch,
                onDownload: onDownload,
                // Most tests in this file don't exercise the delay row -- that
                // has its own coverage in subtitle_track_loading_test.dart (the
                // pure functions) and player_screen.dart (the wiring). A
                // notifier stuck at null keeps the row hidden by default, and
                // the callbacks are never expected to fire.
                subtitleDelayMs: subtitleDelayMs ?? ValueNotifier<int?>(null),
                canSaveDelay: canSaveDelay,
                onNudgeSubtitleDelay: onNudgeSubtitleDelay ?? (_) async {},
                onResetSubtitleDelay: onResetSubtitleDelay ?? () async {},
                onSaveSubtitleDelay: onSaveSubtitleDelay ?? () async {},
              );
              capture?.call(result);
            },
            child: const Text('open'),
          ),
        ),
      ),
    ),
  );
}

void main() {
  useInMemorySubtitlePrefs();

  testWidgets('opens on the OSD material with legible text', (tester) async {
    await tester.pumpWidget(
      _host(
        onSearch: (_) async => const SubtitleSearchOutcome(
          results: [_candidate, _hiCandidate],
          providers: [
            _quotaProvider,
            SubtitleProviderStatus(
              name: 'OpenSubtitles',
              error: 'Daily quota exhausted',
            ),
          ],
        ),
        onDownload: (_) async => _downloaded,
      ),
    );
    await tester.tap(find.text('open'));
    await tester.pumpAndSettle();

    expect(
      find.ancestor(
        of: find.text('Subtitles'),
        matching: find.byType(MydiaGlassSurface),
      ),
      findsOneWidget,
    );
    final colors = osdParagraphColors(
      tester,
      find.byType(SubtitleTrackSelectorSheet),
    );
    expect(colors, isNotEmpty);
    for (final color in colors) {
      expect(osdContrast(color), greaterThanOrEqualTo(4.5), reason: '$color');
    }

    // Results mode is where subtitle_search_results.dart's colours live;
    // the track list above never renders them.
    await tester.tap(find.text('Search online'));
    await tester.pumpAndSettle();
    expect(find.text('Exact match'), findsOneWidget);

    // The selected language chip's label is Palettes.projectionBooth.onPrimary on an
    // Palettes.projectionBooth.primary fill, not the OSD fill, so osdContrast would grade
    // it against the wrong background. It is skipped here and asserted
    // against its real fill below.
    final resultColors = osdParagraphColors(
      tester,
      find.byType(SubtitleTrackSelectorSheet),
      skip: {Palettes.projectionBooth.onPrimary},
    );
    expect(resultColors, isNotEmpty);
    for (final color in resultColors) {
      expect(osdContrast(color), greaterThanOrEqualTo(4.5), reason: '$color');
    }
    expect(
      contrastRatio(
        Palettes.projectionBooth.onPrimary,
        Palettes.projectionBooth.primary,
      ),
      greaterThanOrEqualTo(4.5),
    );
  });

  testWidgets('empty state on the OSD material keeps legible text', (
    tester,
  ) async {
    await tester.pumpWidget(
      _host(
        tracks: const [],
        onSearch: (_) async =>
            const SubtitleSearchOutcome(results: [], providers: []),
        onDownload: (_) async => _downloaded,
      ),
    );
    await tester.tap(find.text('open'));
    await tester.pumpAndSettle();

    expect(find.text('This file has no subtitles.'), findsOneWidget);

    // The empty-state FilledButton's label and icon are Palettes.projectionBooth.background
    // on an Palettes.projectionBooth.textPrimary fill, not the OSD fill, so they are
    // skipped here and asserted against their real fill below.
    final colors = osdParagraphColors(
      tester,
      find.byType(SubtitleTrackSelectorSheet),
      skip: {Palettes.projectionBooth.background},
    );
    expect(colors, isNotEmpty);
    for (final color in colors) {
      expect(osdContrast(color), greaterThanOrEqualTo(4.5), reason: '$color');
    }
    expect(
      contrastRatio(
        Palettes.projectionBooth.background,
        Palettes.projectionBooth.textPrimary,
      ),
      greaterThanOrEqualTo(4.5),
    );
  });

  testWidgets('lists existing tracks and a search entry', (tester) async {
    await tester.pumpWidget(
      _host(
        onSearch: (_) async =>
            const SubtitleSearchOutcome(results: [], providers: []),
        onDownload: (_) async => _downloaded,
      ),
    );

    await tester.tap(find.text('open'));
    await tester.pumpAndSettle();

    expect(find.text('Off'), findsOneWidget);
    expect(find.text('English'), findsOneWidget);
    expect(find.text('Search online'), findsOneWidget);
  });

  testWidgets('offers search as the empty state when the file has no tracks', (
    tester,
  ) async {
    var searched = false;
    await tester.pumpWidget(
      _host(
        tracks: const [],
        onSearch: (_) async {
          searched = true;
          return const SubtitleSearchOutcome(results: [], providers: []);
        },
        onDownload: (_) async => _downloaded,
      ),
    );

    await tester.tap(find.text('open'));
    await tester.pumpAndSettle();

    expect(find.text('This file has no subtitles.'), findsOneWidget);
    // "Off" stays first: turning subtitles off must not need a search.
    expect(find.text('Off'), findsOneWidget);

    // Exactly one search affordance. The bottom row is suppressed in this
    // branch so the sheet never shows two.
    expect(find.text('Search online'), findsOneWidget);

    // Found by key, not by `find.widgetWithText(FilledButton, ...)`.
    // `FilledButton.icon` returns a private `_FilledButtonWithIcon`, and
    // `find.byType` compares `runtimeType` exactly rather than walking the
    // subclass chain, so a type finder silently matches nothing here.
    await tester.tap(find.byKey(SubtitleTrackSelectorSheet.emptySearchKey));
    await tester.pumpAndSettle();

    expect(searched, isTrue);
  });

  testWidgets('keeps the bottom search row when the file has tracks', (
    tester,
  ) async {
    var searched = false;
    await tester.pumpWidget(
      _host(
        onSearch: (_) async {
          searched = true;
          return const SubtitleSearchOutcome(results: [], providers: []);
        },
        onDownload: (_) async => _downloaded,
      ),
    );

    await tester.tap(find.text('open'));
    await tester.pumpAndSettle();

    expect(find.text('This file has no subtitles.'), findsNothing);
    expect(find.byKey(SubtitleTrackSelectorSheet.emptySearchKey), findsNothing);

    await tester.tap(find.text('Search online'));
    await tester.pumpAndSettle();

    expect(searched, isTrue);
  });

  testWidgets('tapping Off returns SubtitleTrackOff, not a cancellation', (
    tester,
  ) async {
    SubtitleTrackSelection? result;

    await tester.pumpWidget(
      _host(
        onSearch: (_) async =>
            const SubtitleSearchOutcome(results: [], providers: []),
        onDownload: (_) async => _downloaded,
        capture: (r) => result = r,
      ),
    );

    await tester.tap(find.text('open'));
    await tester.pumpAndSettle();
    await tester.tap(find.text('Off'));
    await tester.pumpAndSettle();

    expect(result, isA<SubtitleTrackOff>());
    expect(result, isNot(isA<SubtitleTrackSelectionCancelled>()));
  });

  testWidgets('dismissing the sheet with a barrier tap returns a cancellation, '
      'not Off', (tester) async {
    SubtitleTrackSelection? result;

    await tester.pumpWidget(
      _host(
        onSearch: (_) async =>
            const SubtitleSearchOutcome(results: [], providers: []),
        onDownload: (_) async => _downloaded,
        capture: (r) => result = r,
      ),
    );

    await tester.tap(find.text('open'));
    await tester.pumpAndSettle();

    // Tapping outside the sheet, on the modal barrier, is how a real
    // viewer dismisses it without picking anything. The sheet is anchored
    // to the bottom of the screen, so the top-left corner is reliably clear
    // of it and lands on the barrier instead.
    await tester.tapAt(const Offset(10, 10));
    await tester.pumpAndSettle();

    expect(result, isA<SubtitleTrackSelectionCancelled>());
    expect(result, isNot(isA<SubtitleTrackOff>()));
  });

  testWidgets('tapping an existing track returns it wrapped in a pick', (
    tester,
  ) async {
    SubtitleTrackSelection? result;

    await tester.pumpWidget(
      _host(
        onSearch: (_) async =>
            const SubtitleSearchOutcome(results: [], providers: []),
        onDownload: (_) async => _downloaded,
        capture: (r) => result = r,
      ),
    );

    await tester.tap(find.text('open'));
    await tester.pumpAndSettle();
    await tester.tap(find.text('English'));
    await tester.pumpAndSettle();

    expect(result, isA<SubtitleTrackPicked>());
    expect((result as SubtitleTrackPicked).track.id, 'uuid-1');
  });

  testWidgets('shows results after searching', (tester) async {
    await tester.pumpWidget(
      _host(
        onSearch: (_) async => const SubtitleSearchOutcome(
          results: [_candidate],
          providers: [SubtitleProviderStatus(name: 'Mydia Relay')],
        ),
        onDownload: (_) async => _downloaded,
      ),
    );

    await tester.tap(find.text('open'));
    await tester.pumpAndSettle();
    await tester.tap(find.text('Search online'));
    await tester.pumpAndSettle();

    expect(find.text('Movie.2020.1080p.BluRay.srt'), findsOneWidget);
    expect(find.text('Exact match'), findsOneWidget);
    expect(find.text('8.5'), findsOneWidget);
  });

  testWidgets('reports an empty result set', (tester) async {
    await tester.pumpWidget(
      _host(
        onSearch: (_) async => const SubtitleSearchOutcome(
          results: [],
          providers: [SubtitleProviderStatus(name: 'Mydia Relay')],
        ),
        onDownload: (_) async => _downloaded,
      ),
    );

    await tester.tap(find.text('open'));
    await tester.pumpAndSettle();
    await tester.tap(find.text('Search online'));
    await tester.pumpAndSettle();

    expect(find.textContaining('No subtitles found'), findsOneWidget);
  });

  testWidgets('surfaces a provider error', (tester) async {
    await tester.pumpWidget(
      _host(
        onSearch: (_) async => const SubtitleSearchOutcome(
          results: [],
          providers: [
            SubtitleProviderStatus(
              name: 'Mydia Relay',
              error: 'Daily quota exhausted',
            ),
          ],
        ),
        onDownload: (_) async => _downloaded,
      ),
    );

    await tester.tap(find.text('open'));
    await tester.pumpAndSettle();
    await tester.tap(find.text('Search online'));
    await tester.pumpAndSettle();

    expect(find.textContaining('Daily quota exhausted'), findsOneWidget);
  });

  testWidgets('shows provider quota and a hearing-impaired marker', (
    tester,
  ) async {
    await tester.pumpWidget(
      _host(
        onSearch: (_) async => const SubtitleSearchOutcome(
          results: [_hiCandidate],
          providers: [_quotaProvider],
        ),
        onDownload: (_) async => _downloaded,
      ),
    );

    await tester.tap(find.text('open'));
    await tester.pumpAndSettle();
    await tester.tap(find.text('Search online'));
    await tester.pumpAndSettle();

    expect(find.textContaining('42 of 50 left today'), findsOneWidget);
    expect(find.byIcon(Icons.hearing), findsOneWidget);
  });

  testWidgets('shows searching progress before results arrive', (tester) async {
    final completer = Completer<SubtitleSearchOutcome>();

    await tester.pumpWidget(
      _host(
        onSearch: (_) => completer.future,
        onDownload: (_) async => _downloaded,
      ),
    );

    await tester.tap(find.text('open'));
    await tester.pumpAndSettle();
    await tester.tap(find.text('Search online'));
    await tester.pump();

    // The search has not resolved yet: the sheet must show that it is
    // working rather than sitting blank or still showing the track list.
    expect(find.text('Searching for subtitles...'), findsOneWidget);
    expect(find.byType(CircularProgressIndicator), findsOneWidget);
    expect(find.text('Movie.2020.1080p.BluRay.srt'), findsNothing);

    completer.complete(
      const SubtitleSearchOutcome(
        results: [_candidate],
        providers: [SubtitleProviderStatus(name: 'Mydia Relay')],
      ),
    );
    await tester.pumpAndSettle();

    expect(find.text('Movie.2020.1080p.BluRay.srt'), findsOneWidget);
  });

  testWidgets('shows downloading progress before the sheet closes', (
    tester,
  ) async {
    final completer = Completer<SubtitleTrack>();
    SubtitleTrackSelection? result;

    await tester.pumpWidget(
      _host(
        onSearch: (_) async => const SubtitleSearchOutcome(
          results: [_candidate],
          providers: [SubtitleProviderStatus(name: 'Mydia Relay')],
        ),
        onDownload: (_) => completer.future,
        capture: (r) => result = r,
      ),
    );

    await tester.tap(find.text('open'));
    await tester.pumpAndSettle();
    await tester.tap(find.text('Search online'));
    await tester.pumpAndSettle();
    await tester.tap(find.text('Movie.2020.1080p.BluRay.srt'));
    await tester.pump();

    // The download has not resolved yet: closing early would return
    // nothing meaningful, and re-tapping is exactly what a blank screen
    // invites.
    expect(find.text('Downloading subtitle...'), findsOneWidget);
    expect(result, isNull);

    completer.complete(_downloaded);
    await tester.pumpAndSettle();

    expect(result, isA<SubtitleTrackPicked>());
  });

  testWidgets('returns the downloaded track when a result is tapped', (
    tester,
  ) async {
    SubtitleTrackSelection? result;

    await tester.pumpWidget(
      _host(
        onSearch: (_) async => const SubtitleSearchOutcome(
          results: [_candidate],
          providers: [SubtitleProviderStatus(name: 'Mydia Relay')],
        ),
        onDownload: (_) async => _downloaded,
        capture: (r) => result = r,
      ),
    );

    await tester.tap(find.text('open'));
    await tester.pumpAndSettle();
    await tester.tap(find.text('Search online'));
    await tester.pumpAndSettle();
    await tester.tap(find.text('Movie.2020.1080p.BluRay.srt'));
    await tester.pumpAndSettle();

    expect(result, isA<SubtitleTrackPicked>());
    expect((result as SubtitleTrackPicked).track.id, 'uuid-new');
  });

  testWidgets('surfaces a search failure with a plain message, not the raw '
      'exception', (tester) async {
    await tester.pumpWidget(
      _host(
        onSearch: (_) async => throw Exception('relay unreachable'),
        onDownload: (_) async => _downloaded,
      ),
    );

    await tester.tap(find.text('open'));
    await tester.pumpAndSettle();
    await tester.tap(find.text('Search online'));
    await tester.pumpAndSettle();

    // The exception's own text must never reach the viewer: today it is a
    // developer-facing placeholder message, and after Task 16 it will be a
    // GraphQL client's `OperationException` dump.
    expect(find.textContaining('relay unreachable'), findsNothing);
    expect(find.textContaining('Subtitle search failed'), findsOneWidget);
  });

  testWidgets('surfaces a download failure with a plain message, not the raw '
      'exception, and does not close the sheet', (tester) async {
    SubtitleTrackSelection? result;

    await tester.pumpWidget(
      _host(
        onSearch: (_) async => const SubtitleSearchOutcome(
          results: [_candidate],
          providers: [SubtitleProviderStatus(name: 'Mydia Relay')],
        ),
        onDownload: (_) async => throw Exception('download failed'),
        capture: (r) => result = r,
      ),
    );

    await tester.tap(find.text('open'));
    await tester.pumpAndSettle();
    await tester.tap(find.text('Search online'));
    await tester.pumpAndSettle();
    await tester.tap(find.text('Movie.2020.1080p.BluRay.srt'));
    await tester.pumpAndSettle();

    expect(find.textContaining('download failed'), findsNothing);
    expect(find.textContaining('Could not download'), findsOneWidget);
    expect(result, isNull);
  });

  testWidgets('shows a SubtitleActionException message verbatim instead of the '
      'generic download copy', (tester) async {
    await tester.pumpWidget(
      _host(
        onSearch: (_) async => const SubtitleSearchOutcome(
          results: [_candidate],
          providers: [SubtitleProviderStatus(name: 'Mydia Relay')],
        ),
        onDownload: (_) async => throw const SubtitleActionException(
          'These search results expired. Search again.',
        ),
      ),
    );

    await tester.tap(find.text('open'));
    await tester.pumpAndSettle();
    await tester.tap(find.text('Search online'));
    await tester.pumpAndSettle();
    await tester.tap(find.text('Movie.2020.1080p.BluRay.srt'));
    await tester.pumpAndSettle();

    // A candidate's token expires after fifteen minutes, and the generic
    // "Could not download that subtitle. Try again." invites re-tapping the
    // same stale token forever. Catches an implementation that renders the
    // fallback for every failure alike.
    expect(
      find.text('These search results expired. Search again.'),
      findsOneWidget,
    );
    expect(find.textContaining('Could not download'), findsNothing);
    // And catches one that reaches for `toString()`, which would prefix the
    // class name onto a line written for a viewer.
    expect(find.textContaining('SubtitleActionException'), findsNothing);
  });

  testWidgets('shows a SubtitleActionException message verbatim instead of the '
      'generic search copy', (tester) async {
    await tester.pumpWidget(
      _host(
        onSearch: (_) async => throw const SubtitleActionException(
          'Subtitle search needs a connection to your server.',
        ),
        onDownload: (_) async => _downloaded,
      ),
    );

    await tester.tap(find.text('open'));
    await tester.pumpAndSettle();
    await tester.tap(find.text('Search online'));
    await tester.pumpAndSettle();

    expect(
      find.text('Subtitle search needs a connection to your server.'),
      findsOneWidget,
    );
    expect(find.textContaining('Subtitle search failed'), findsNothing);
  });

  testWidgets('adjusting a language chip re-runs the search with a different '
      'language set', (tester) async {
    final calls = <List<String>>[];

    await tester.pumpWidget(
      _host(
        onSearch: (languages) async {
          calls.add(languages);
          return const SubtitleSearchOutcome(results: [], providers: []);
        },
        onDownload: (_) async => _downloaded,
      ),
    );

    await tester.tap(find.text('open'));
    await tester.pumpAndSettle();
    await tester.tap(find.text('Search online'));
    await tester.pumpAndSettle();

    expect(calls, hasLength(1));

    await tester.tap(find.byKey(const ValueKey('language-chip-es')));
    await tester.pumpAndSettle();

    expect(calls, hasLength(2));
    // Asserts the delta rather than assuming 'es' was *added*: under a
    // Spanish test locale it would already be selected by default, and the
    // tap would remove it instead. Either direction, the set must actually
    // change, and specifically on 'es'.
    expect(calls[1].toSet(), isNot(equals(calls[0].toSet())));
    expect(calls[1].contains('es'), isNot(calls[0].contains('es')));
  });

  testWidgets('refuses to deselect the last remaining language', (
    tester,
  ) async {
    final calls = <List<String>>[];

    await tester.pumpWidget(
      _host(
        onSearch: (languages) async {
          calls.add(languages);
          return const SubtitleSearchOutcome(results: [], providers: []);
        },
        onDownload: (_) async => _downloaded,
      ),
    );

    await tester.tap(find.text('open'));
    await tester.pumpAndSettle();
    await tester.tap(find.text('Search online'));
    await tester.pumpAndSettle();

    // Strip down to exactly one selected language, deselecting every other
    // one the test's device locale happened to start with, so this test
    // does not assume a specific default list.
    var current = calls.single;
    for (final code in current.skip(1).toList()) {
      await tester.tap(find.byKey(ValueKey('language-chip-$code')));
      await tester.pumpAndSettle();
      current = calls.last;
    }
    expect(current, hasLength(1));
    final callsBeforeLastToggle = calls.length;

    // Attempting to deselect the one remaining language must be refused --
    // otherwise every future search would silently run against nothing.
    await tester.tap(find.byKey(ValueKey('language-chip-${current.single}')));
    await tester.pumpAndSettle();

    expect(calls, hasLength(callsBeforeLastToggle));
  });

  testWidgets('a language outside the curated chip roster still gets a chip and '
      'can be adjusted', (tester) async {
    // The in-memory box `useInMemorySubtitlePrefs()` opens in setUp. It must
    // stay in memory: toggling a chip below fires `SubtitleLanguagePrefs.save`,
    // and a disk-backed box leaves a write the fake-async zone never drives.
    final box = Hive.box<List<dynamic>>(SubtitleLanguagePrefs.boxName);
    // Written directly, bypassing `save`, to seed a language the curated
    // roster in `subtitle_track_selector.dart` does not include -- the
    // scenario a device locale outside that fixed list produces.
    await box.put('languages', ['th', 'en']);

    await tester.pumpWidget(
      _host(
        onSearch: (_) async =>
            const SubtitleSearchOutcome(results: [], providers: []),
        onDownload: (_) async => _downloaded,
      ),
    );

    await tester.tap(find.text('open'));
    await tester.pumpAndSettle();
    await tester.tap(find.text('Search online'));
    await tester.pumpAndSettle();

    // 'th' is not in the curated roster (`SubtitleCandidate.searchLanguages`
    // has no Thai entry, only the list behind "More languages"), so without unioning the roster with whatever is
    // actually selected, this chip would never render and 'th' could never
    // be seen or removed.
    expect(find.text('Thai'), findsOneWidget);

    await tester.tap(find.byKey(const ValueKey('language-chip-th')));
    await tester.pumpAndSettle();

    expect(find.text('Thai'), findsNothing);
  });

  testWidgets('"More languages" shows the other languages and a tap searches '
      'for one', (tester) async {
    final calls = <List<String>>[];
    await tester.pumpWidget(
      _host(
        onSearch: (languages) async {
          calls.add(languages);
          return const SubtitleSearchOutcome(results: [], providers: []);
        },
        onDownload: (_) async => _downloaded,
      ),
    );

    await tester.tap(find.text('open'));
    await tester.pumpAndSettle();
    await tester.tap(find.text('Search online'));
    await tester.pumpAndSettle();
    expect(find.text('Romanian'), findsNothing);

    await tester.tap(find.text('More languages'));
    await tester.pumpAndSettle();
    for (final name in ['Albanian', 'Bosnian', 'Croatian', 'Serbian']) {
      expect(find.text(name), findsOneWidget);
    }

    final romanian = find.byKey(const ValueKey('language-chip-ro'));
    await tester.ensureVisible(romanian);
    await tester.pumpAndSettle();
    await tester.tap(romanian);
    await tester.pumpAndSettle();
    expect(calls.last, contains('ro'));

    await tester.tap(find.text('Fewer languages'));
    await tester.pumpAndSettle();
    expect(find.text('Albanian'), findsNothing);
    expect(find.text('Romanian'), findsOneWidget);
  });

  testWidgets('every language leaves room for results on a short landscape '
      'screen', (tester) async {
    tester.view.physicalSize = const Size(640, 360);
    tester.view.devicePixelRatio = 1;
    addTearDown(tester.view.reset);
    await tester.pumpWidget(
      _host(
        onSearch: (_) async => const SubtitleSearchOutcome(
          results: [_candidate],
          providers: [SubtitleProviderStatus(name: 'Mydia Relay')],
          error: 'One provider failed',
        ),
        onDownload: (_) async => _downloaded,
      ),
    );

    await tester.tap(find.text('open'));
    await tester.pumpAndSettle();
    await tester.ensureVisible(find.text('Search online'));
    await tester.pumpAndSettle();
    await tester.tap(find.text('Search online'));
    await tester.pumpAndSettle();
    await tester.tap(find.text('More languages'));
    await tester.pumpAndSettle();

    // An overflow would already have failed the test.
    expect(
      tester.getSize(find.byType(SubtitleSearchResults)).height,
      greaterThanOrEqualTo(40),
    );
  });

  testWidgets('tapping "Back to tracks" returns to the track list', (
    tester,
  ) async {
    await tester.pumpWidget(
      _host(
        onSearch: (_) async => const SubtitleSearchOutcome(
          results: [_candidate],
          providers: [SubtitleProviderStatus(name: 'Mydia Relay')],
        ),
        onDownload: (_) async => _downloaded,
      ),
    );

    await tester.tap(find.text('open'));
    await tester.pumpAndSettle();
    await tester.tap(find.text('Search online'));
    await tester.pumpAndSettle();
    expect(find.text('Movie.2020.1080p.BluRay.srt'), findsOneWidget);

    await tester.tap(find.text('Back to tracks'));
    await tester.pumpAndSettle();

    // Back on the track list: "Off" and the existing track are reachable
    // again, and the search result is no longer on screen.
    expect(find.text('Off'), findsOneWidget);
    expect(find.text('English'), findsOneWidget);
    expect(find.text('Movie.2020.1080p.BluRay.srt'), findsNothing);
  });

  testWidgets('a second tap on a result while the first download is still in '
      'flight is ignored', (tester) async {
    var downloadCalls = 0;
    final completer = Completer<SubtitleTrack>();

    await tester.pumpWidget(
      _host(
        onSearch: (_) async => const SubtitleSearchOutcome(
          results: [_candidate],
          providers: [SubtitleProviderStatus(name: 'Mydia Relay')],
        ),
        onDownload: (_) {
          downloadCalls++;
          return completer.future;
        },
      ),
    );

    await tester.tap(find.text('open'));
    await tester.pumpAndSettle();
    await tester.tap(find.text('Search online'));
    await tester.pumpAndSettle();

    // Two taps before either has a chance to rebuild the sheet out of
    // `results` mode -- the scenario a fast double-tap produces. `_mode`
    // flips to `downloading` synchronously inside the first tap's
    // `setState`, so the second tap, landing on the same still-rendered
    // tile, must see that and refuse to issue a second download.
    await tester.tap(find.text('Movie.2020.1080p.BluRay.srt'));
    await tester.tap(find.text('Movie.2020.1080p.BluRay.srt'));
    await tester.pump();

    expect(downloadCalls, 1);

    completer.complete(_downloaded);
    await tester.pumpAndSettle();
  });

  testWidgets('hides the delay row when the notifier is null', (tester) async {
    await tester.pumpWidget(
      _host(
        onSearch: (_) async =>
            const SubtitleSearchOutcome(results: [], providers: []),
        onDownload: (_) async => _downloaded,
      ),
    );

    await tester.tap(find.text('open'));
    await tester.pumpAndSettle();

    expect(find.text('Subtitle delay'), findsNothing);
  });

  testWidgets('shows the delay row with the current value when the '
      'notifier has one', (tester) async {
    final delay = ValueNotifier<int?>(250);
    addTearDown(delay.dispose);

    await tester.pumpWidget(
      _host(
        onSearch: (_) async =>
            const SubtitleSearchOutcome(results: [], providers: []),
        onDownload: (_) async => _downloaded,
        subtitleDelayMs: delay,
      ),
    );

    await tester.tap(find.text('open'));
    await tester.pumpAndSettle();

    expect(find.text('Subtitle delay'), findsOneWidget);
    expect(find.text('+250 ms'), findsOneWidget);
  });

  testWidgets('the delay row updates live when the notifier changes while the '
      'sheet is already open', (tester) async {
    // The sheet is a separate route from whatever owns the notifier, so
    // this is what proves a keyboard nudge (or the initial offsets load)
    // reaches the row without the sheet having to be reopened.
    final delay = ValueNotifier<int?>(0);
    addTearDown(delay.dispose);

    await tester.pumpWidget(
      _host(
        onSearch: (_) async =>
            const SubtitleSearchOutcome(results: [], providers: []),
        onDownload: (_) async => _downloaded,
        subtitleDelayMs: delay,
      ),
    );

    await tester.tap(find.text('open'));
    await tester.pumpAndSettle();
    expect(find.text('+0 ms'), findsOneWidget);

    delay.value = -400;
    await tester.pump();

    expect(find.text('-400 ms'), findsOneWidget);
  });

  testWidgets('the stepper buttons nudge by the documented +/-100ms', (
    tester,
  ) async {
    final deltas = <int>[];
    final delay = ValueNotifier<int?>(0);
    addTearDown(delay.dispose);

    await tester.pumpWidget(
      _host(
        onSearch: (_) async =>
            const SubtitleSearchOutcome(results: [], providers: []),
        onDownload: (_) async => _downloaded,
        subtitleDelayMs: delay,
        onNudgeSubtitleDelay: (delta) async => deltas.add(delta),
      ),
    );

    await tester.tap(find.text('open'));
    await tester.pumpAndSettle();

    await tester.tap(find.byKey(const ValueKey('subtitle-delay-increment')));
    await tester.tap(find.byKey(const ValueKey('subtitle-delay-decrement')));
    await tester.pump();

    expect(deltas, [100, -100]);
  });

  testWidgets('Reset and Save call their own callbacks', (tester) async {
    var resetCalls = 0;
    var saveCalls = 0;
    final delay = ValueNotifier<int?>(300);
    addTearDown(delay.dispose);

    await tester.pumpWidget(
      _host(
        onSearch: (_) async =>
            const SubtitleSearchOutcome(results: [], providers: []),
        onDownload: (_) async => _downloaded,
        subtitleDelayMs: delay,
        onResetSubtitleDelay: () async => resetCalls++,
        onSaveSubtitleDelay: () async => saveCalls++,
      ),
    );

    await tester.tap(find.text('open'));
    await tester.pumpAndSettle();

    await tester.tap(find.byKey(const ValueKey('subtitle-delay-reset')));
    await tester.tap(find.byKey(const ValueKey('subtitle-delay-save')));
    await tester.pump();

    expect(resetCalls, 1);
    expect(saveCalls, 1);
  });

  testWidgets(
    'hides Save but keeps the steppers and Reset when canSaveDelay is '
    'false',
    (tester) async {
      // Stands in for the sheet having been opened on an mpv-native track:
      // the caller (player_screen.dart) computes canSaveDelay from
      // canSaveSubtitleDelay(currentTrack?.id) and passes false for that
      // case. This test only pins the sheet's own reaction to that flag, not
      // the id-space reasoning behind it -- that lives in
      // subtitle_track_loading_test.dart's canSaveSubtitleDelay coverage.
      final delay = ValueNotifier<int?>(300);
      addTearDown(delay.dispose);

      await tester.pumpWidget(
        _host(
          onSearch: (_) async =>
              const SubtitleSearchOutcome(results: [], providers: []),
          onDownload: (_) async => _downloaded,
          subtitleDelayMs: delay,
          canSaveDelay: false,
        ),
      );

      await tester.tap(find.text('open'));
      await tester.pumpAndSettle();

      expect(
        find.text('Subtitle delay'),
        findsOneWidget,
        reason:
            'the row itself must still show -- the live delay still '
            'applies for the current session even though it cannot be '
            'saved',
      );
      expect(
        find.byKey(const ValueKey('subtitle-delay-decrement')),
        findsOneWidget,
      );
      expect(
        find.byKey(const ValueKey('subtitle-delay-increment')),
        findsOneWidget,
      );
      expect(
        find.byKey(const ValueKey('subtitle-delay-reset')),
        findsOneWidget,
      );
      expect(
        find.byKey(const ValueKey('subtitle-delay-save')),
        findsNothing,
        reason:
            'Save must be absent, not merely disabled -- a control that '
            'reports success and silently does not persist is worse than no '
            'control at all',
      );
    },
  );

  // Regression coverage: the delay row's IconButton/TextButton onPressed
  // fields take a VoidCallback, so a bare `() => onNudge(-100)` discards the
  // Future onNudge/onReset/onSave return. A rejection then escaped as an
  // unhandled exception with no error state anywhere in the sheet. These pin
  // that each action is awaited by a guarded handler that catches the
  // failure and surfaces it instead of letting it escape.
  testWidgets(
    'a rejected nudge surfaces an error instead of an unhandled exception',
    (tester) async {
      final delay = ValueNotifier<int?>(0);
      addTearDown(delay.dispose);

      await tester.pumpWidget(
        _host(
          onSearch: (_) async =>
              const SubtitleSearchOutcome(results: [], providers: []),
          onDownload: (_) async => _downloaded,
          subtitleDelayMs: delay,
          onNudgeSubtitleDelay: (_) async => throw Exception('nudge failed'),
        ),
      );

      await tester.tap(find.text('open'));
      await tester.pumpAndSettle();

      await tester.tap(find.byKey(const ValueKey('subtitle-delay-increment')));
      await tester.pumpAndSettle();

      expect(find.textContaining('Could not adjust'), findsOneWidget);
    },
  );

  testWidgets(
    'a rejected reset surfaces an error instead of an unhandled exception',
    (tester) async {
      final delay = ValueNotifier<int?>(300);
      addTearDown(delay.dispose);

      await tester.pumpWidget(
        _host(
          onSearch: (_) async =>
              const SubtitleSearchOutcome(results: [], providers: []),
          onDownload: (_) async => _downloaded,
          subtitleDelayMs: delay,
          onResetSubtitleDelay: () async => throw Exception('reset failed'),
        ),
      );

      await tester.tap(find.text('open'));
      await tester.pumpAndSettle();

      await tester.tap(find.byKey(const ValueKey('subtitle-delay-reset')));
      await tester.pumpAndSettle();

      expect(find.textContaining('Could not reset'), findsOneWidget);
    },
  );

  testWidgets(
    'a rejected save surfaces an error instead of an unhandled exception',
    (tester) async {
      final delay = ValueNotifier<int?>(300);
      addTearDown(delay.dispose);

      await tester.pumpWidget(
        _host(
          onSearch: (_) async =>
              const SubtitleSearchOutcome(results: [], providers: []),
          onDownload: (_) async => _downloaded,
          subtitleDelayMs: delay,
          onSaveSubtitleDelay: () async => throw Exception('save failed'),
        ),
      );

      await tester.tap(find.text('open'));
      await tester.pumpAndSettle();

      await tester.tap(find.byKey(const ValueKey('subtitle-delay-save')));
      await tester.pumpAndSettle();

      expect(find.textContaining('Could not save'), findsOneWidget);
    },
  );

  testWidgets(
    'a SubtitleActionException from a delay action is shown verbatim',
    (tester) async {
      final delay = ValueNotifier<int?>(0);
      addTearDown(delay.dispose);

      await tester.pumpWidget(
        _host(
          onSearch: (_) async =>
              const SubtitleSearchOutcome(results: [], providers: []),
          onDownload: (_) async => _downloaded,
          subtitleDelayMs: delay,
          onNudgeSubtitleDelay: (_) async =>
              throw const SubtitleActionException(
                'Your session expired. Sign in again.',
              ),
        ),
      );

      await tester.tap(find.text('open'));
      await tester.pumpAndSettle();

      await tester.tap(find.byKey(const ValueKey('subtitle-delay-increment')));
      await tester.pumpAndSettle();

      expect(find.text('Your session expired. Sign in again.'), findsOneWidget);
      expect(find.textContaining('Could not adjust'), findsNothing);
    },
  );

  testWidgets('a successful nudge after a prior failure clears the error', (
    tester,
  ) async {
    final delay = ValueNotifier<int?>(0);
    addTearDown(delay.dispose);
    var shouldFail = true;

    await tester.pumpWidget(
      _host(
        onSearch: (_) async =>
            const SubtitleSearchOutcome(results: [], providers: []),
        onDownload: (_) async => _downloaded,
        subtitleDelayMs: delay,
        onNudgeSubtitleDelay: (_) async {
          if (shouldFail) throw Exception('nudge failed');
        },
      ),
    );

    await tester.tap(find.text('open'));
    await tester.pumpAndSettle();

    await tester.tap(find.byKey(const ValueKey('subtitle-delay-increment')));
    await tester.pumpAndSettle();
    expect(find.textContaining('Could not adjust'), findsOneWidget);

    shouldFail = false;
    await tester.tap(find.byKey(const ValueKey('subtitle-delay-increment')));
    await tester.pumpAndSettle();

    expect(find.textContaining('Could not adjust'), findsNothing);
  });

  testWidgets('the sheet carries the size row even with no track selected', (
    tester,
  ) async {
    await tester.pumpWidget(
      _host(
        onSearch: (_) async =>
            const SubtitleSearchOutcome(results: [], providers: []),
        onDownload: (_) async => _downloaded,
      ),
    );
    await tester.tap(find.text('open'));
    await tester.pumpAndSettle();

    expect(find.byKey(const ValueKey('subtitle-size-value')), findsOneWidget);
  });

  testWidgets('stepping the size stores it and dismissing still cancels', (
    tester,
  ) async {
    final storage = MockAuthStorage();
    SubtitleTrackSelection? outcome;
    await tester.pumpWidget(
      _host(
        onSearch: (_) async =>
            const SubtitleSearchOutcome(results: [], providers: []),
        onDownload: (_) async => _downloaded,
        settingsStorage: storage,
        capture: (result) => outcome = result,
      ),
    );
    await tester.tap(find.text('open'));
    await tester.pumpAndSettle();

    await tester.ensureVisible(
      find.byKey(const ValueKey('subtitle-size-increment')),
    );
    await tester.tap(find.byKey(const ValueKey('subtitle-size-increment')));
    await tester.pumpAndSettle();
    expect(storage.contents['subtitle_size'], 'large');

    await tester.tapAt(const Offset(5, 5)); // barrier
    await tester.pumpAndSettle();
    expect(outcome, isA<SubtitleTrackSelectionCancelled>());
  });
}

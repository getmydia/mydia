import 'package:liquid_glass_lens/liquid_glass_lens.dart';
import 'package:material_ui/material_ui.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:player/presentation/widgets/glass_surface.dart';
import 'package:player/l10n/l10n.dart';
import 'package:player/core/playback/playback_memory.dart';
import 'package:player/core/playback/stats/playback_stats.dart';
import 'package:player/core/playback/stats/stats_metrics.dart';
import 'package:player/core/playback/stats/stats_report.dart';
import 'package:player/core/theme/depth_tokens.dart';
import 'package:player/presentation/widgets/playback_stats/stats_panel.dart';
import 'package:player/presentation/widgets/playback_stats/stats_sparkline.dart';
import 'package:player/presentation/widgets/video_controls/chrome_bottom_bar.dart';

import '../../../test_utils/osd_contrast.dart';

const _sample = StatsSample(
  bufferedAhead: Duration(milliseconds: 18400),
  position: Duration(minutes: 24, seconds: 11),
  droppedFrames: 0,
  droppedFramesTotal: 0,
  throughputKbps: 6200,
  history: [],
);

StatsSample sampleWithHistory() => StatsSample(
  bufferedAhead: const Duration(milliseconds: 18400),
  position: const Duration(minutes: 24, seconds: 11),
  droppedFrames: 0,
  droppedFramesTotal: 0,
  throughputKbps: 6200,
  softwareRendering: true,
  sourceColor: const ColorParams(
    primaries: 'bt.2020',
    gamma: 'pq',
    peakNits: 1000,
  ),
  outputColor: const ColorParams(primaries: 'bt.709', gamma: 'bt.1886'),
  history: List.generate(
    30,
    (i) => StatsPoint(bufferedMs: 18000 + i * 40, throughputKbps: 6200),
  ),
);

const _context = StatsContext(
  mode: PlaybackMode.transcode,
  qualityLabel: 'Auto -> 1080p',
  duration: Duration(hours: 1, minutes: 52, seconds: 40),
  why: StatsWhyFallback(FailureReason.decodeTooSlow),
  whyDetail: 'decodeTooSlow: 47 drops in last 10s (limit 12)',
  sourceLabel: '2160p hevc - 14.2 Mb/s - mkv',
  videoLabel: '1920x1080 h264 - 23.976 fps',
  decoderLabel: 'h264 (vaapi)',
  hardwareDecode: true,
  audioLabel: 'eac3 5.1 - 48 kHz - eng',
  linkLabel: 'direct p2p - 1 peer',
  hdr: StatsHdr(format: 'HDR10', by: HdrTonemapper.server),
  outputHeadroom: 1.2,
  outputPotentialHeadroom: 16,
);

Future<StatsMetrics> pumpPanel(
  WidgetTester tester, {
  required Size viewport,
  bool tv = false,
  StatsSample sample = _sample,
  StatsContext context = _context,
  VoidCallback? onCopy,
  VoidCallback? onClose,
}) async {
  final metrics = StatsMetrics.resolve(
    viewport: viewport,
    directionalPrimary: tv,
  )!;
  await tester.pumpWidget(
    MaterialApp(
      localizationsDelegates: AppLocalizations.localizationsDelegates,
      supportedLocales: AppLocalizations.supportedLocales,
      home: Scaffold(
        backgroundColor: Colors.black,
        body: SizedBox(
          width: viewport.width,
          height: viewport.height,
          child: Stack(
            children: [
              Positioned(
                top: metrics.top,
                left: metrics.gutter,
                child: StatsPanel(
                  sample: sample,
                  context: context,
                  metrics: metrics,
                  onCopy: onCopy,
                  onClose: onClose,
                ),
              ),
            ],
          ),
        ),
      ),
    ),
  );
  return metrics;
}

/// The panel's rows/sparkline `Scrollable`, whichever density resolved. Used
/// to assert on `position.maxScrollExtent` rather than on the `Scrollable`
/// widget's mere presence, which a `SingleChildScrollView` satisfies at
/// every density regardless of whether its content actually overflows.
ScrollableState panelScrollable(WidgetTester tester) {
  final scrollable = find.descendant(
    of: find.byKey(StatsPanel.panelKey),
    matching: find.byType(Scrollable),
  );
  return tester.state<ScrollableState>(scrollable.first);
}

void main() {
  testWidgets('the full panel draws every row and the sparkline', (
    tester,
  ) async {
    await pumpPanel(
      tester,
      viewport: const Size(1280, 720),
      sample: sampleWithHistory(),
    );

    for (final id in StatsRowId.values) {
      expect(
        find.byKey(StatsPanel.rowKey(id)),
        findsOneWidget,
        reason: 'expected a ${id.name} row',
      );
    }
    expect(find.byKey(StatsSparkline.painterKey), findsOneWidget);
  });

  testWidgets('compact drops the long tail and the sparkline', (tester) async {
    await pumpPanel(
      tester,
      viewport: const Size(844, 390),
      sample: sampleWithHistory(),
    );

    expect(find.byKey(StatsPanel.rowKey(StatsRowId.playing)), findsOneWidget);
    expect(find.byKey(StatsPanel.rowKey(StatsRowId.source)), findsNothing);
    expect(find.byKey(StatsPanel.rowKey(StatsRowId.audio)), findsNothing);
    expect(find.byKey(StatsPanel.rowKey(StatsRowId.position)), findsNothing);
    expect(find.byKey(StatsSparkline.painterKey), findsNothing);
  });

  // A focusable button in the panel would join D-pad traversal and fight
  // the OSD's own focus scope. The remote tier dismisses the panel from
  // the quality sheet instead.
  testWidgets('the tv panel has no buttons', (tester) async {
    await pumpPanel(
      tester,
      viewport: const Size(1920, 1080),
      tv: true,
      sample: sampleWithHistory(),
      onCopy: () {},
      onClose: () {},
    );

    expect(find.byKey(StatsPanel.copyKey), findsNothing);
    expect(find.byKey(StatsPanel.closeKey), findsNothing);
    expect(find.byType(IconButton), findsNothing);
  });

  testWidgets('a row with no value is absent from the tree', (tester) async {
    await pumpPanel(
      tester,
      viewport: const Size(1280, 720),
      context: const StatsContext(
        mode: PlaybackMode.direct,
        qualityLabel: 'Original',
        duration: Duration(minutes: 30),
        linkLabel: 'server - https',
      ),
      sample: const StatsSample(
        bufferedAhead: Duration(seconds: 4),
        position: Duration(seconds: 90),
      ),
    );

    expect(find.byKey(StatsPanel.rowKey(StatsRowId.decoder)), findsNothing);
    expect(find.byKey(StatsPanel.rowKey(StatsRowId.frames)), findsNothing);
    expect(find.byKey(StatsPanel.rowKey(StatsRowId.throughput)), findsNothing);
    expect(find.byKey(StatsPanel.rowKey(StatsRowId.link)), findsOneWidget);
  });

  testWidgets('the buttons report taps', (tester) async {
    var copied = 0;
    var closed = 0;
    await pumpPanel(
      tester,
      viewport: const Size(1280, 720),
      sample: sampleWithHistory(),
      onCopy: () => copied++,
      onClose: () => closed++,
    );

    await tester.tap(find.byKey(StatsPanel.copyKey));
    await tester.tap(find.byKey(StatsPanel.closeKey));
    await tester.pump();

    expect(copied, 1);
    expect(closed, 1);
  });

  // The row set and the Why row's text length both vary at runtime, so the
  // panel's content height cannot be pinned to a declared constant (see
  // `StatsMetrics.fullMinHeight`'s dartdoc). What must hold instead is that
  // the panel never draws past the room `StatsMetrics.resolve` measured out
  // for it: it either shrinks to its content or scrolls to stay inside
  // `metrics.maxHeight`, and never throws a layout exception doing either.
  testWidgets('each variant never exceeds its available height', (
    tester,
  ) async {
    for (final probe in const [
      (Size(1280, 720), false),
      (Size(844, 390), false),
      (Size(1920, 1080), true),
    ]) {
      final metrics = await pumpPanel(
        tester,
        viewport: probe.$1,
        tv: probe.$2,
        sample: sampleWithHistory(),
        onCopy: () {},
        onClose: () {},
      );

      expect(tester.takeException(), isNull);
      final height = tester.getSize(find.byKey(StatsPanel.panelKey)).height;
      expect(
        height,
        lessThanOrEqualTo(metrics.maxHeight),
        reason:
            'panel at ${probe.$1} rendered ${height}px against '
            '${metrics.maxHeight}px available',
      );
    }
  });

  // A future change that clips the overflowing rows instead of scrolling
  // them would still pass the height assertion above (a clipped panel also
  // never exceeds `metrics.maxHeight`), so it needs its own guard. Merely
  // finding a `Scrollable` is not enough either: a `SingleChildScrollView`
  // is in the tree at every density, so that alone would still pass if a
  // future change made compact's content always fit, silently losing the
  // property this test claims. Asserting `maxScrollExtent > 0` is the real
  // claim: compact's content genuinely exceeds the 844x390 phone's
  // available room, so it genuinely has something left to scroll to.
  testWidgets('the compact panel scrolls its rows', (tester) async {
    await pumpPanel(
      tester,
      viewport: const Size(844, 390),
      sample: sampleWithHistory(),
      onCopy: () {},
      onClose: () {},
    );

    expect(panelScrollable(tester).position.maxScrollExtent, greaterThan(0));
  });

  // The tv tier's whole reason for existing is that a D-pad cannot scroll
  // an unfocusable scroll view, so `StatsMetrics.tvMinHeight` must
  // genuinely be enough room for the tv panel's content with nothing left
  // over to scroll to. `tvMinHeight` is exactly the tv panel's measured
  // content height (no slack at the boundary), so this pumps the panel at
  // the viewport where available height equals `tvMinHeight` precisely,
  // derived from the same constants `StatsMetrics.resolve` itself reads
  // rather than a hardcoded number, and asserts there is nothing to scroll.
  testWidgets('the tv panel needs no scrolling at its minimum height', (
    tester,
  ) async {
    const width = 1920.0;
    final cornerInsetBottom = ChromeMetrics.resolve(
      width: width,
      height: 1080,
      touchPrimary: false,
      remote: true,
    ).cornerInsetBottom;
    final viewport = Size(
      width,
      StatsMetrics.tvMinHeight +
          StatsMetrics.topInsetFor(compactTouch: false) +
          cornerInsetBottom,
    );

    final metrics = await pumpPanel(
      tester,
      viewport: viewport,
      tv: true,
      sample: sampleWithHistory(),
      onCopy: () {},
      onClose: () {},
    );

    expect(
      metrics.density,
      StatsDensity.tv,
      reason: 'the fixture must land on the tv tier, not fall back',
    );
    expect(tester.takeException(), isNull);
    expect(panelScrollable(tester).position.maxScrollExtent, 0);
  });

  testWidgets('sits on the OSD material', (tester) async {
    await pumpPanel(tester, viewport: const Size(1280, 720));

    final surface = tester.widget<GlassSurface>(
      find.descendant(
        of: find.byKey(StatsPanel.panelKey),
        matching: find.byType(MydiaGlassSurface),
      ),
    );
    expect(surface.blurSigma, DepthTokens.osdBlurSigma);
    expect(surface.shadows, DepthTokens.osdShadowPanel);
  });

  testWidgets('every glyph holds 4.5:1 on the OSD material at every density', (
    tester,
  ) async {
    for (final probe in const [
      (Size(1280, 720), false),
      (Size(844, 390), false),
      (Size(1920, 1080), true),
    ]) {
      await pumpPanel(
        tester,
        viewport: probe.$1,
        tv: probe.$2,
        sample: sampleWithHistory(),
        onCopy: () {},
        onClose: () {},
      );

      final colors = osdParagraphColors(
        tester,
        find.byKey(StatsPanel.panelKey),
      );
      expect(colors, isNotEmpty);
      for (final color in colors) {
        expect(
          osdContrast(color),
          greaterThanOrEqualTo(4.5),
          reason: '$color at ${probe.$1}',
        );
      }
    }
  });
}

// The Linux branch of the video surface: no platform view, a transparent box
// whose global rect goes to the plugin, and the plugin's `surfaceLost`
// routed to the binding of the handle it names.

import 'dart:async';

import 'package:flutter/foundation.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:material_ui/material_ui.dart';
import 'package:media_kit/media_kit.dart';
import 'package:player/core/player/mpv_surface_channel.dart';
import 'package:player/core/player/subtitle_size.dart';
import 'package:player/core/player/video_scaling.dart';
import 'package:player/presentation/screens/player/player_screen.dart';
import 'package:player/presentation/widgets/video_surface/player_video_surface.dart';

class _Surface implements MpvSurface {
  final attaches = <(int, int, Rect?, double?)>[];
  final rects = <(int, Rect, double)>[];

  /// What [awaitVideoOutput] answers.
  VideoOutputStart start = VideoOutputStart.started;

  // ignore: close_sinks
  final lost = StreamController<int>.broadcast();

  @override
  Future<void> attach(
    int handle,
    int viewId, {
    Rect? rect,
    double? devicePixelRatio,
  }) async {
    attaches.add((handle, viewId, rect, devicePixelRatio));
  }

  @override
  Future<void> setRect(int handle, Rect rect, double devicePixelRatio) async {
    rects.add((handle, rect, devicePixelRatio));
  }

  @override
  Future<VideoOutputStart> awaitVideoOutput(int handle) async => start;

  @override
  Future<void> setOption(int handle, String name, String value) async {}

  @override
  Future<void> detach(int handle) async {}

  @override
  Future<SurfaceEligibility> eligibility() async =>
      const SurfaceEligibility(surface: true, gpuNextRenderer: true);

  @override
  Future<AppliedTarget?> appliedTarget(int handle) async => null;

  @override
  Stream<DisplayInfo> get display => const Stream.empty();

  @override
  Stream<int> get surfaceLost => lost.stream;
}

class _Player extends PlatformPlayer {
  _Player(int handle) : super(configuration: const PlayerConfiguration()) {
    _handle.complete(handle);
  }

  final _handle = Completer<int>();

  @override
  Future<int> get handle => _handle.future;

  @override
  // ignore: must_call_super, the fake has no native player to release.
  Future<void> dispose() async {}
}

MpvSurfaceBinding _binding(_Surface surface, {int handle = 4}) =>
    MpvSurfaceBinding(
      player: Player(platformPlayer: _Player(handle)),
      surface: surface,
    );

Widget _surfaceAt(MpvSurfaceBinding binding, Rect rect) => Directionality(
  textDirection: TextDirection.ltr,
  child: Stack(
    children: [
      Positioned.fromRect(
        rect: rect,
        child: PlayerVideoSurface(
          binding: binding,
          scaling: VideoScaling.fit,
          subtitleSize: SubtitleSize.medium,
        ),
      ),
    ],
  ),
);

/// Linux, at a device pixel ratio of 1 unless the test sets its own.
/// Reset through `addTearDown`, which runs before the binding checks that
/// no debug variable was left set.
void _onLinux(WidgetTester tester) {
  debugDefaultTargetPlatformOverride = TargetPlatform.linux;
  addTearDown(() => debugDefaultTargetPlatformOverride = null);
  tester.view.devicePixelRatio = 1;
  addTearDown(tester.view.reset);
}

void main() {
  testWidgets('linux builds no platform view', (tester) async {
    _onLinux(tester);
    final binding = _binding(_Surface());
    await tester.pumpWidget(
      _surfaceAt(binding, const Rect.fromLTWH(0, 0, 400, 300)),
    );
    await tester.pump();

    expect(find.byType(AppKitView), findsNothing);
    expect(find.byType(UiKitView), findsNothing);
    expect(find.byType(PlatformViewLink), findsNothing);
    expect(find.byKey(binding.viewKey), findsOneWidget);
  });

  testWidgets('linux surface paints nothing opaque under the box', (
    tester,
  ) async {
    _onLinux(tester);
    final binding = _binding(_Surface());
    await tester.pumpWidget(
      MaterialApp(
        home: PlayerScreen.playerFrame(
          background: Colors.transparent,
          child: PlayerVideoSurface(
            binding: binding,
            scaling: VideoScaling.fit,
            subtitleSize: SubtitleSize.medium,
          ),
        ),
      ),
    );
    await tester.pump();

    final box = find.byKey(binding.viewKey);
    final coloredBoxes = tester.widgetList<ColoredBox>(
      find.ancestor(of: box, matching: find.byType(ColoredBox)),
    );
    for (final colored in coloredBoxes) {
      expect(colored.color.a, 0, reason: 'a ColoredBox covers the video');
    }
    final materials = tester.widgetList<Material>(
      find.ancestor(of: box, matching: find.byType(Material)),
    );
    for (final material in materials) {
      expect(
        material.color == null ||
            material.type == MaterialType.transparency ||
            material.color!.a == 0,
        isTrue,
        reason: 'a Material paints ${material.color} over the video',
      );
    }
    final scaffold = tester.widget<Scaffold>(
      find.ancestor(of: box, matching: find.byType(Scaffold)),
    );
    expect(scaffold.backgroundColor, Colors.transparent);
  });

  testWidgets('rect is sent once per frame after layout changes', (
    tester,
  ) async {
    _onLinux(tester);
    final surface = _Surface();
    final binding = _binding(surface);
    var rect = const Rect.fromLTWH(0, 0, 400, 300);
    late StateSetter setRect;
    await tester.pumpWidget(
      StatefulBuilder(
        builder: (context, setState) {
          setRect = setState;
          return _surfaceAt(binding, rect);
        },
      ),
    );
    await tester.pump();
    expect(await binding.attach(), SurfaceAttach.attached);
    expect(surface.rects, isEmpty, reason: 'the attach carried the rect');

    // A resize and a move in the same frame.
    setRect(() => rect = const Rect.fromLTWH(0, 0, 640, 360));
    setRect(() => rect = const Rect.fromLTWH(20, 30, 640, 360));
    await tester.pump();

    expect(surface.rects, [(4, const Rect.fromLTWH(20, 30, 640, 360), 1.0)]);

    // A frame that changes nothing sends nothing.
    setRect(() {});
    await tester.pump();
    expect(surface.rects, hasLength(1));
  });

  testWidgets('rect converts with a fractional device pixel ratio', (
    tester,
  ) async {
    _onLinux(tester);
    tester.view.devicePixelRatio = 1.25;
    tester.view.physicalSize = const Size(1280, 800);
    final surface = _Surface();
    final binding = _binding(surface);
    const rect = Rect.fromLTWH(10.4, 20.6, 800.2, 450.4);
    await tester.pumpWidget(_surfaceAt(binding, rect));
    await tester.pump();

    expect(await binding.attach(), SurfaceAttach.attached);

    final (handle, viewId, sent, dpr) = surface.attaches.single;
    expect(handle, 4);
    expect(viewId, 0);
    expect(sent, tester.getRect(find.byKey(binding.viewKey)));
    expect(sent!.left, closeTo(10.4, 1e-9));
    expect(sent.top, closeTo(20.6, 1e-9));
    expect(sent.width, closeTo(800.2, 1e-9));
    expect(sent.height, closeTo(450.4, 1e-9));
    expect(dpr, 1.25);
  });

  testWidgets('attach waits for the first rect', (tester) async {
    _onLinux(tester);
    final surface = _Surface();
    final binding = _binding(surface);

    SurfaceAttach? attached;
    unawaited(binding.attach().then((v) => attached = v));
    await tester.pump();
    expect(surface.attaches, isEmpty, reason: 'no box has been laid out');
    expect(attached, isNull);

    await tester.pumpWidget(
      _surfaceAt(binding, const Rect.fromLTWH(5, 6, 320, 180)),
    );
    await tester.pump();

    expect(attached, SurfaceAttach.attached);
    expect(surface.attaches.single, (
      4,
      0,
      const Rect.fromLTWH(5, 6, 320, 180),
      1.0,
    ));
  });

  testWidgets('surfaceLost falls back without recording', (tester) async {
    _onLinux(tester);
    final surface = _Surface();
    final binding = _binding(surface, handle: 8);
    var rect = const Rect.fromLTWH(0, 0, 400, 300);
    late StateSetter setRect;
    await tester.pumpWidget(
      StatefulBuilder(
        builder: (context, setState) {
          setRect = setState;
          return _surfaceAt(binding, rect);
        },
      ),
    );
    await tester.pump();
    expect(await binding.attach(), SurfaceAttach.attached);

    var lost = false;
    unawaited(binding.lost.then((_) => lost = true));
    surface.lost.add(9);
    await tester.pump();
    expect(lost, isFalse, reason: 'another handle lost its surface');

    surface.lost.add(8);
    await tester.pump();
    expect(lost, isTrue);
    expect(binding.isLost, isTrue);

    // With nothing attached the plugin answers `failed`, which would record
    // a failure against this version; the binding reports the loss instead.
    surface.start = VideoOutputStart.failed;
    expect(await binding.awaitVideoOutput(), VideoOutputStart.lost);

    setRect(() => rect = const Rect.fromLTWH(0, 0, 800, 450));
    await tester.pump();
    expect(surface.rects, isEmpty, reason: 'the surface is gone');
  });
}

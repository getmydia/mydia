import 'package:flutter_test/flutter_test.dart';
import 'package:material_ui/material_ui.dart';
import 'package:media_kit/media_kit.dart';
import 'package:player/core/player/stream_timeline.dart';
import 'package:player/presentation/widgets/gesture_controls.dart';

/// Never touches native mpv; see gesture_chrome_composition_test.dart.
class _FakePlatformPlayer extends PlatformPlayer {
  _FakePlatformPlayer() : super(configuration: const PlayerConfiguration());

  final List<double> volumes = [];

  @override
  Future<void> setVolume(double volume) async => volumes.add(volume);
}

/// A phone in landscape, 800x360.
Future<_FakePlatformPlayer> _pump(
  WidgetTester tester, {
  bool verticalSwipes = true,
  double gestureInset = 0,
}) async {
  tester.view.devicePixelRatio = 1;
  tester.view.physicalSize = const Size(800, 360);
  tester.view.systemGestureInsets = FakeViewPadding(
    top: gestureInset,
    bottom: gestureInset,
  );
  addTearDown(tester.view.reset);
  final platform = _FakePlatformPlayer();
  final player = Player(platformPlayer: platform);
  addTearDown(player.dispose);
  await tester.pumpWidget(
    MaterialApp(
      home: GestureControls(
        player: player,
        timeline: StreamTimeline.zero,
        onSeekToReal: (_) async {},
        verticalSwipes: verticalSwipes,
        child: const SizedBox.expand(),
      ),
    ),
  );
  return platform;
}

Future<void> _swipe(WidgetTester tester, Offset from, double dy) async {
  await tester.timedDragFrom(
    from,
    Offset(0, dy),
    const Duration(milliseconds: 200),
  );
  await tester.pump();
}

/// Lets the indicators' 500ms hide timers fire.
Future<void> _settle(WidgetTester tester) =>
    tester.pump(const Duration(seconds: 1));

void main() {
  testWidgets('a swipe from the middle changes the volume', (tester) async {
    final platform = await _pump(tester);

    await _swipe(tester, const Offset(600, 180), 90);

    expect(platform.volumes, isNotEmpty);
    await _settle(tester);
  });

  // Android's swipes for quick settings and home, which it also sends here.
  for (final (name, y, dy) in [
    ('top', 2.0, 200.0),
    ('bottom', 358.0, -200.0),
  ]) {
    testWidgets('a swipe from the $name edge changes nothing', (tester) async {
      final platform = await _pump(tester);

      await _swipe(tester, Offset(600, y), dy);
      await _swipe(tester, Offset(200, y), dy);

      expect(platform.volumes, isEmpty);
      expect(find.byType(LinearProgressIndicator), findsNothing);
      await _settle(tester);
    });
  }

  testWidgets('a swipe works again after one from the edge', (tester) async {
    final platform = await _pump(tester);

    await _swipe(tester, const Offset(600, 2), 200);
    await _swipe(tester, const Offset(600, 180), 90);

    expect(platform.volumes, isNotEmpty);
    await _settle(tester);
  });

  testWidgets('a taller system gesture area widens the margin', (tester) async {
    final platform = await _pump(tester, gestureInset: 80);

    await _swipe(tester, const Offset(600, 70), 90);

    expect(platform.volumes, isEmpty);
    await _settle(tester);
  });

  testWidgets('switched off, no swipe changes anything', (tester) async {
    final platform = await _pump(tester, verticalSwipes: false);

    await _swipe(tester, const Offset(600, 180), 90);
    await _swipe(tester, const Offset(200, 180), 90);

    expect(platform.volumes, isEmpty);
    expect(find.byType(LinearProgressIndicator), findsNothing);
    await _settle(tester);
  });
}

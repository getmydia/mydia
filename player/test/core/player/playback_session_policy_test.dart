import 'package:flutter/widgets.dart' show AppLifecycleState;
import 'package:flutter_test/flutter_test.dart';
import 'package:media_kit/media_kit.dart';
import 'package:player/core/playback/playback_controller.dart'
    show awaitFirstAdvance;
import 'package:player/core/player/playback_session_policy.dart';
import 'package:player/core/player/screen_wakelock.dart';

/// A media_kit player with no decoder, whose `playing` the test drives.
class _FakePlatformPlayer extends PlatformPlayer {
  _FakePlatformPlayer({bool playing = false})
    : super(configuration: const PlayerConfiguration()) {
    state = state.copyWith(playing: playing);
  }

  int pauseCalls = 0;
  int playCalls = 0;

  void setPosition(Duration value) {
    state = state.copyWith(position: value);
    positionController.add(value);
  }

  void setPlaying(bool value) {
    state = state.copyWith(playing: value);
    playingController.add(value);
  }

  @override
  Future<void> pause() async {
    pauseCalls++;
    setPlaying(false);
  }

  @override
  Future<void> play() async {
    playCalls++;
    setPlaying(true);
  }
}

void main() {
  TestWidgetsFlutterBinding.ensureInitialized();

  late List<bool> toggles;
  late ScreenWakelockCounter counter;

  setUp(() {
    toggles = [];
    counter = ScreenWakelockCounter(
      toggle: (enable) async => toggles.add(enable),
    );
  });

  PlaybackSessionPolicy policyFor(_FakePlatformPlayer fake) =>
      PlaybackSessionPolicy(
        player: Player(platformPlayer: fake),
        wakelock: counter,
      );

  test('wakelock follows playing both ways', () async {
    final fake = _FakePlatformPlayer();
    final policy = policyFor(fake);
    addTearDown(policy.dispose);
    await pumpEventQueue();
    expect(toggles, isEmpty);

    fake.setPlaying(true);
    await pumpEventQueue();
    expect(toggles, [true]);
    expect(counter.held, isTrue);

    fake.setPlaying(false);
    await pumpEventQueue();
    expect(toggles, [true, false]);
    expect(counter.held, isFalse);
  });

  test('a policy built while playing acquires at once', () async {
    final policy = policyFor(_FakePlatformPlayer(playing: true));
    addTearDown(policy.dispose);
    await pumpEventQueue();
    expect(toggles, [true]);
  });

  test('dispose releases and ignores later events', () async {
    final fake = _FakePlatformPlayer(playing: true);
    final policy = policyFor(fake);
    await pumpEventQueue();
    policy.dispose();
    await pumpEventQueue();
    expect(toggles, [true, false]);

    fake.setPlaying(true);
    policy.handleLifecycle(AppLifecycleState.paused);
    await pumpEventQueue();
    expect(toggles, [true, false]);
    expect(fake.pauseCalls, 0);
  });

  test("a disposed policy does not release a newer policy's lock", () async {
    final old = policyFor(_FakePlatformPlayer(playing: true));
    final next = policyFor(_FakePlatformPlayer(playing: true));
    addTearDown(next.dispose);
    await pumpEventQueue();

    old.dispose();
    await pumpEventQueue();
    expect(toggles, [true]);
    expect(counter.held, isTrue);
  });

  test('paused and detached pause a playing player once', () async {
    final fake = _FakePlatformPlayer(playing: true);
    final policy = policyFor(fake);
    addTearDown(policy.dispose);

    policy.handleLifecycle(AppLifecycleState.paused);
    await pumpEventQueue();
    expect(fake.pauseCalls, 1);

    policy.handleLifecycle(AppLifecycleState.detached);
    await pumpEventQueue();
    expect(fake.pauseCalls, 1);
  });

  test('detached alone pauses a playing player', () async {
    final fake = _FakePlatformPlayer(playing: true);
    final policy = policyFor(fake);
    addTearDown(policy.dispose);

    policy.handleLifecycle(AppLifecycleState.detached);
    await pumpEventQueue();
    expect(fake.pauseCalls, 1);
  });

  test('inactive and hidden do nothing', () async {
    final fake = _FakePlatformPlayer(playing: true);
    final policy = policyFor(fake);
    addTearDown(policy.dispose);

    policy.handleLifecycle(AppLifecycleState.inactive);
    policy.handleLifecycle(AppLifecycleState.hidden);
    await pumpEventQueue();
    expect(fake.pauseCalls, 0);
  });

  test('paused player is left alone on background', () async {
    final fake = _FakePlatformPlayer();
    final policy = policyFor(fake);
    addTearDown(policy.dispose);

    policy.handleLifecycle(AppLifecycleState.paused);
    await pumpEventQueue();
    expect(fake.pauseCalls, 0);
  });

  test('nothing resumes on foreground', () async {
    final fake = _FakePlatformPlayer(playing: true);
    final policy = policyFor(fake);
    addTearDown(policy.dispose);

    policy.handleLifecycle(AppLifecycleState.paused);
    policy.handleLifecycle(AppLifecycleState.resumed);
    await pumpEventQueue();
    expect(fake.playCalls, 0);
    expect(fake.state.playing, isFalse);
  });

  test(
    'playback that starts while backgrounded is paused once it advances',
    () async {
      final fake = _FakePlatformPlayer();
      final policy = policyFor(fake);
      addTearDown(policy.dispose);

      policy.handleLifecycle(AppLifecycleState.paused);
      fake.setPlaying(true);
      await pumpEventQueue();
      expect(
        fake.pauseCalls,
        0,
        reason: 'a source switch waits for this playback to advance',
      );

      fake.setPosition(const Duration(milliseconds: 200));
      await pumpEventQueue();
      expect(fake.pauseCalls, 1);
    },
  );

  test('returning before playback advances cancels the pause', () async {
    final fake = _FakePlatformPlayer();
    final policy = policyFor(fake);
    addTearDown(policy.dispose);

    policy.handleLifecycle(AppLifecycleState.paused);
    fake.setPlaying(true);
    await pumpEventQueue();
    policy.handleLifecycle(AppLifecycleState.hidden);
    policy.handleLifecycle(AppLifecycleState.inactive);
    fake.setPosition(const Duration(milliseconds: 200));
    await pumpEventQueue();
    expect(fake.pauseCalls, 0);
  });

  test('a backgrounded source switch lands before the pause', () async {
    final fake = _FakePlatformPlayer(playing: true);
    var switching = false;
    final player = Player(platformPlayer: fake);
    final policy = PlaybackSessionPolicy(
      player: player,
      wakelock: counter,
      deferPause: () => switching,
    );
    addTearDown(policy.dispose);

    // The phone locks while the old source plays: paused at once.
    policy.handleLifecycle(AppLifecycleState.paused);
    await pumpEventQueue();
    expect(fake.pauseCalls, 1);

    // A switch opens the replacement, plays it, then waits for it to advance
    // past the first position it sees, as `replaceSource` does.
    switching = true;
    fake.setPlaying(true);
    await pumpEventQueue(); // the policy subscribes to positions
    final landed = awaitFirstAdvance(
      player.stream.position,
      timeout: const Duration(seconds: 5),
    );
    fake.setPosition(const Duration(seconds: 30)); // the seek lands
    fake.setPosition(const Duration(seconds: 30, milliseconds: 200));
    await landed;
    expect(fake.pauseCalls, 1, reason: 'no pause while the switch is open');

    switching = false;
    fake.setPosition(const Duration(seconds: 30, milliseconds: 400));
    await pumpEventQueue();
    expect(fake.pauseCalls, 2, reason: 'paused once the switch has landed');
  });

  test('locking mid-switch waits for the switch to land', () async {
    final fake = _FakePlatformPlayer(playing: true);
    var switching = true;
    final player = Player(platformPlayer: fake);
    final policy = PlaybackSessionPolicy(
      player: player,
      wakelock: counter,
      deferPause: () => switching,
    );
    addTearDown(policy.dispose);
    final landed = awaitFirstAdvance(
      player.stream.position,
      timeout: const Duration(seconds: 5),
    );

    // The replacement is playing but has not advanced yet when the phone locks.
    policy.handleLifecycle(AppLifecycleState.paused);
    await pumpEventQueue();
    expect(fake.pauseCalls, 0, reason: 'the switch still waits for an advance');

    fake.setPosition(const Duration(seconds: 30));
    fake.setPosition(const Duration(seconds: 30, milliseconds: 200));
    await landed;
    expect(fake.pauseCalls, 0);

    switching = false;
    fake.setPosition(const Duration(seconds: 30, milliseconds: 400));
    await pumpEventQueue();
    expect(fake.pauseCalls, 1, reason: 'paused once the switch has landed');

    policy.handleLifecycle(AppLifecycleState.inactive);
    policy.handleLifecycle(AppLifecycleState.resumed);
    await pumpEventQueue();
    expect(fake.playCalls, 0, reason: 'nothing resumes on return');
  });

  test('a position that has not moved does not pause', () async {
    final fake = _FakePlatformPlayer();
    final policy = policyFor(fake);
    addTearDown(policy.dispose);

    policy.handleLifecycle(AppLifecycleState.paused);
    fake.setPlaying(true);
    fake.setPosition(Duration.zero);
    await pumpEventQueue();
    expect(fake.pauseCalls, 0);
  });

  test('playback that starts after returning is left alone', () async {
    final fake = _FakePlatformPlayer();
    final policy = policyFor(fake);
    addTearDown(policy.dispose);

    policy.handleLifecycle(AppLifecycleState.paused);
    policy.handleLifecycle(AppLifecycleState.inactive);
    policy.handleLifecycle(AppLifecycleState.resumed);
    fake.setPlaying(true);
    await pumpEventQueue();
    expect(fake.pauseCalls, 0);
  });

  test('toggle failure is swallowed', () async {
    final failing = ScreenWakelockCounter(
      toggle: (_) async => throw Exception('no plugin'),
    );
    failing.acquire();
    await pumpEventQueue();
    expect(failing.held, isTrue);
    failing.release();
    await pumpEventQueue();
    expect(failing.held, isFalse);
  });

  test('release with nothing held does not toggle', () async {
    counter.release();
    await pumpEventQueue();
    expect(toggles, isEmpty);
    expect(counter.held, isFalse);
  });
}

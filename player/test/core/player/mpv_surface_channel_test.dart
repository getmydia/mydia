import 'package:flutter/foundation.dart';
import 'package:flutter/services.dart';
import 'package:flutter_riverpod/flutter_riverpod.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:player/core/player/mpv_surface_channel.dart';
import 'package:player/core/player/surface_attach_options.dart';

void main() {
  TestWidgetsFlutterBinding.ensureInitialized();

  const channel = MethodChannel('mydia/mpv-surface');

  Future<VideoOutputStart> answer(Object? reply) {
    TestDefaultBinaryMessengerBinding.instance.defaultBinaryMessenger
        .setMockMethodCallHandler(channel, (call) async {
          expect(call.method, 'awaitVideoOutput');
          expect(call.arguments, {'handle': 5});
          return reply;
        });
    return const MpvSurfaceChannel().awaitVideoOutput(5);
  }

  tearDown(() {
    TestDefaultBinaryMessengerBinding.instance.defaultBinaryMessenger
        .setMockMethodCallHandler(channel, null);
  });

  group('MpvSurfaceChannel.eligibility', () {
    Future<SurfaceEligibility> ask(Future<Object?> Function() reply) {
      TestDefaultBinaryMessengerBinding.instance.defaultBinaryMessenger
          .setMockMethodCallHandler(channel, (call) async {
            expect(call.method, 'eligibility');
            return reply();
          });
      return const MpvSurfaceChannel().eligibility();
    }

    test('eligibility parses the plugin map', () async {
      final e = await ask(
        () async => {'surface': true, 'gpuNextRenderer': true},
      );
      expect(e.surface, isTrue);
      expect(e.gpuNextRenderer, isTrue);
      expect(e.reason, isNull);
    });

    test('eligibility maps a missing plugin to none', () async {
      TestDefaultBinaryMessengerBinding.instance.defaultBinaryMessenger
          .setMockMethodCallHandler(channel, null);
      final e = await const MpvSurfaceChannel().eligibility();
      expect(e.surface, isFalse);
      expect(e.gpuNextRenderer, isFalse);
      final failed = await ask(() async => throw PlatformException(code: 'x'));
      expect(failed.surface, isFalse);
    });

    test('eligibility parses reason noColorManagement', () async {
      final e = await ask(
        () async => {
          'surface': false,
          'gpuNextRenderer': true,
          'reason': 'noColorManagement',
        },
      );
      expect(e.surface, isFalse);
      expect(e.reason, SurfaceIneligibleReason.noColorManagement);
    });
  });

  group('MpvSurfaceChannel.awaitVideoOutput', () {
    test('started', () async {
      expect(
        await answer({'started': true, 'failed': false}),
        VideoOutputStart.started,
      );
    });

    test('failed when mpv rejected the video output', () async {
      expect(
        await answer({'started': false, 'failed': true}),
        VideoOutputStart.failed,
      );
    });

    test('timed out when the output is neither up nor rejected', () async {
      expect(
        await answer({'started': false, 'failed': false}),
        VideoOutputStart.timedOut,
      );
    });

    test('timed out on an empty reply', () async {
      expect(await answer(null), VideoOutputStart.timedOut);
    });
  });

  group('MpvSurfaceChannel on Linux', () {
    MethodCall? sent;
    void record(Object? reply) {
      TestDefaultBinaryMessengerBinding.instance.defaultBinaryMessenger
          .setMockMethodCallHandler(channel, (call) async {
            sent = call;
            return reply;
          });
    }

    setUp(() {
      sent = null;
      debugDefaultTargetPlatformOverride = TargetPlatform.linux;
    });
    tearDown(() => debugDefaultTargetPlatformOverride = null);

    test('linux attach sends rect and devicePixelRatio', () async {
      record(null);
      await const MpvSurfaceChannel().attach(
        7,
        0,
        rect: const Rect.fromLTWH(10.5, 20.25, 800, 450),
        devicePixelRatio: 1.25,
      );
      expect(sent!.method, 'attach');
      expect(sent!.arguments, {
        'handle': 7,
        'viewId': 0,
        'options': [
          for (final (name, value) in surfaceAttachOptions(
            platform: TargetPlatform.linux,
          ))
            [name, value],
        ],
        'rect': [10.5, 20.25, 800.0, 450.0],
        'devicePixelRatio': 1.25,
      });
    });

    test('macOS attach sends no rect', () async {
      debugDefaultTargetPlatformOverride = TargetPlatform.macOS;
      record(null);
      await const MpvSurfaceChannel().attach(3, 42);
      final args = sent!.arguments as Map<Object?, Object?>;
      expect(args.keys, unorderedEquals(['handle', 'viewId', 'options']));
    });

    test('setRect sends logical rect and dpr', () async {
      record(null);
      await const MpvSurfaceChannel().setRect(
        7,
        const Rect.fromLTWH(1.5, 2, 640, 360.5),
        1.5,
      );
      expect(sent!.method, 'setRect');
      expect(sent!.arguments, {
        'handle': 7,
        'rect': [1.5, 2.0, 640.0, 360.5],
        'devicePixelRatio': 1.5,
      });
    });

    test('appliedTarget passes the plugin names through', () async {
      record({
        'primaries': 'bt.2020',
        'transfer': 'pq',
        'peak': 1000.0,
        'tagged': true,
      });
      final target = await const MpvSurfaceChannel().appliedTarget(7);
      expect(sent!.method, 'appliedTarget');
      expect(sent!.arguments, {'handle': 7});
      expect(target!.primaries, 'bt.2020');
      expect(target.transfer, 'pq');
      expect(target.peak, 1000.0);
      expect(target.tagged, isTrue);
    });

    test('appliedTarget reads an auto peak as null', () async {
      record({
        'primaries': 'auto',
        'transfer': 'auto',
        'peak': null,
        'tagged': false,
      });
      final target = await const MpvSurfaceChannel().appliedTarget(7);
      expect(target!.peak, isNull);
      expect(target.tagged, isFalse);
    });

    test('appliedTarget is null without a plugin or on an error', () async {
      expect(await const MpvSurfaceChannel().appliedTarget(7), isNull);
      TestDefaultBinaryMessengerBinding.instance.defaultBinaryMessenger
          .setMockMethodCallHandler(
            channel,
            (call) async => throw PlatformException(code: 'no-window'),
          );
      expect(await const MpvSurfaceChannel().appliedTarget(7), isNull);
    });

    test('display parses the Linux fields', () {
      final info = DisplayInfo.fromMap({
        'screenName': 'DP-2',
        'hdr': true,
        'primaries': 'bt2020',
        'transfer': 'pq',
        'maxLuminance': 1000.0,
        'referenceLuminance': 203.0,
      });
      expect(info.screenName, 'DP-2');
      expect(info.hdr, isTrue);
      expect(info.primaries, 'bt2020');
      expect(info.transfer, 'pq');
      expect(info.maxLuminance, 1000.0);
      expect(info.referenceLuminance, 203.0);
      expect(info.edrHeadroom, 1);
    });

    test('a macOS display map leaves the Linux fields empty', () {
      final info = DisplayInfo.fromMap({
        'edrHeadroom': 2.0,
        'potentialHeadroom': 4.0,
        'screenName': 'Built-in',
      });
      expect(info.hdr, isFalse);
      expect(info.transfer, isNull);
      expect(info.primaries, isNull);
      expect(info.maxLuminance, isNull);
      expect(info.referenceLuminance, isNull);
    });

    test('surfaceLost and display share the event channel', () async {
      const events = EventChannel('mydia/mpv-surface/display');
      TestDefaultBinaryMessengerBinding.instance.defaultBinaryMessenger
          .setMockStreamHandler(
            events,
            MockStreamHandler.inline(
              onListen: (arguments, sink) {
                sink.success({'screenName': 'DP-2', 'hdr': true});
                sink.success({'event': 'surfaceLost', 'handle': 9});
              },
            ),
          );
      addTearDown(
        () => TestDefaultBinaryMessengerBinding.instance.defaultBinaryMessenger
            .setMockStreamHandler(events, null),
      );
      const surface = MpvSurfaceChannel();
      final displays = <DisplayInfo>[];
      final lost = <int>[];
      final a = surface.display.listen(displays.add);
      final b = surface.surfaceLost.listen(lost.add);
      await pumpEventQueue();
      await a.cancel();
      await b.cancel();

      expect(displays.map((d) => d.screenName), ['DP-2']);
      expect(lost, [9]);
    });

    test(
      'a display listener that joins late gets the latest description',
      () async {
        const events = EventChannel('mydia/mpv-surface/display');
        var listens = 0;
        TestDefaultBinaryMessengerBinding.instance.defaultBinaryMessenger
            .setMockStreamHandler(
              events,
              MockStreamHandler.inline(
                onListen: (arguments, sink) {
                  listens++;
                  // The plugin replays only on the channel's first listen.
                  sink.success({'screenName': 'DP-$listens', 'hdr': true});
                },
              ),
            );
        addTearDown(
          () => TestDefaultBinaryMessengerBinding
              .instance
              .defaultBinaryMessenger
              .setMockStreamHandler(events, null),
        );
        const surface = MpvSurfaceChannel();
        final lost = surface.surfaceLost.listen((_) {});
        final first = <DisplayInfo>[];
        final a = surface.display.listen(first.add);
        await pumpEventQueue();
        await a.cancel();

        // Stats closed and reopened while surfaceLost keeps the channel open.
        final second = <DisplayInfo>[];
        final b = surface.display.listen(second.add);
        await pumpEventQueue();
        await b.cancel();
        await lost.cancel();

        expect(listens, 1);
        expect(first.map((d) => d.screenName), ['DP-1']);
        expect(second.map((d) => d.screenName), ['DP-1']);

        // With every listener gone the cache goes too: the next listen gets
        // the plugin's fresh replay, not a stale copy before it.
        final third = <DisplayInfo>[];
        final c = surface.display.listen(third.add);
        await pumpEventQueue();
        await c.cancel();
        expect(third.map((d) => d.screenName), ['DP-2']);
      },
    );

    test('surfaceEligibilityProvider never completes with an error', () async {
      // Not a map: invokeMapMethod throws a TypeError, which the channel
      // does not catch itself.
      record('yes');
      final container = ProviderContainer();
      addTearDown(container.dispose);

      final e = await container.read(surfaceEligibilityProvider.future);

      expect(sent?.method, 'eligibility');
      expect(e.surface, isFalse);
      expect(e.gpuNextRenderer, isFalse);
    });
  });

  group('MpvSurfaceChannel.attach', () {
    Future<Object?> sent(MpvSurfaceChannel surface) async {
      Object? arguments;
      TestDefaultBinaryMessengerBinding.instance.defaultBinaryMessenger
          .setMockMethodCallHandler(channel, (call) async {
            expect(call.method, 'attach');
            arguments = call.arguments;
            return null;
          });
      await surface.attach(5, 0);
      return arguments;
    }

    test('sends the attach options', () async {
      expect(await sent(const MpvSurfaceChannel()), {
        'handle': 5,
        'viewId': 0,
        'options': [
          for (final (name, value) in surfaceAttachOptions()) [name, value],
        ],
      });
    });

    test('sends the override instead, when given one', () async {
      expect(
        await sent(
          const MpvSurfaceChannel.withAttachOptions([
            ('vo', 'gpu-next'),
            ('gpu-api', 'nonexistent'),
          ]),
        ),
        {
          'handle': 5,
          'viewId': 0,
          'options': [
            ['vo', 'gpu-next'],
            ['gpu-api', 'nonexistent'],
          ],
        },
      );
    });
  });
}

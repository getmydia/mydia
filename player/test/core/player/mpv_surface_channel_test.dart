import 'package:flutter/services.dart';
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

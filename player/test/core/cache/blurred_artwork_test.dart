import 'dart:async';
import 'dart:typed_data';
import 'dart:ui' as ui;

import 'package:flutter/rendering.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:material_ui/material_ui.dart';
import 'package:player/core/cache/blurred_artwork.dart';

/// Hands out one image and counts how often it is loaded.
class _Artwork extends ImageProvider<_Artwork> {
  _Artwork(this.image);

  final ui.Image image;
  int loads = 0;

  @override
  Future<_Artwork> obtainKey(ImageConfiguration configuration) async => this;

  @override
  ImageStreamCompleter loadImage(_Artwork key, ImageDecoderCallback decode) {
    loads++;
    return OneFrameImageStreamCompleter(
      Future.value(ImageInfo(image: image.clone())),
    );
  }
}

class _Broken extends ImageProvider<_Broken> {
  @override
  Future<_Broken> obtainKey(ImageConfiguration configuration) async => this;

  @override
  ImageStreamCompleter loadImage(_Broken key, ImageDecoderCallback decode) =>
      OneFrameImageStreamCompleter(Future.error(StateError('no artwork')));
}

/// Fails its first load, as artwork does while the connection is down.
class _Flaky extends _Artwork {
  _Flaky(super.image);

  @override
  ImageStreamCompleter loadImage(_Artwork key, ImageDecoderCallback decode) {
    if (loads > 0) return super.loadImage(key, decode);
    loads++;
    // As CachedNetworkImageProvider does: a failure is not kept.
    scheduleMicrotask(() => PaintingBinding.instance.imageCache.evict(key));
    return OneFrameImageStreamCompleter(
      Future.error(StateError('no connection')),
    );
  }
}

/// High-contrast blocks, 16:9.
Future<ui.Image> _blocks() {
  final recorder = ui.PictureRecorder();
  final canvas = Canvas(recorder);
  const colors = [Colors.white, Colors.red, Colors.blue, Colors.black];
  for (var x = 0; x < 8; x++) {
    for (var y = 0; y < 5; y++) {
      canvas.drawRect(
        Rect.fromLTWH(x * 160, y * 160, 160, 160),
        Paint()..color = colors[(x * 3 + y) % colors.length],
      );
    }
  }
  return recorder.endRecording().toImage(1280, 720);
}

const _viewport = Size(640, 640);
const _sigma = 40.0;

Future<Uint8List> _pixels(WidgetTester tester, Widget child) async {
  final key = GlobalKey();
  await tester.pumpWidget(
    Center(
      child: RepaintBoundary(
        key: key,
        child: SizedBox.fromSize(
          size: _viewport,
          child: ColoredBox(color: Colors.black, child: child),
        ),
      ),
    ),
  );
  await tester.runAsync(
    () => Future<void>.delayed(const Duration(milliseconds: 100)),
  );
  await tester.pump();
  final boundary =
      key.currentContext!.findRenderObject()! as RenderRepaintBoundary;
  return (await tester.runAsync(() async {
    final image = await boundary.toImage();
    final data = await image.toByteData();
    image.dispose();
    return data!.buffer.asUint8List();
  }))!;
}

void main() {
  setUp(() => PaintingBinding.instance.imageCache.clear());

  testWidgets('matches a live blur of the same artwork', (tester) async {
    tester.view.physicalSize = const Size(800, 800);
    tester.view.devicePixelRatio = 1;
    addTearDown(tester.view.reset);
    final image = (await tester.runAsync(_blocks))!;
    addTearDown(image.dispose);

    final live = await _pixels(
      tester,
      ImageFiltered(
        imageFilter: ui.ImageFilter.blur(
          sigmaX: _sigma,
          sigmaY: _sigma,
          tileMode: TileMode.decal,
        ),
        child: RawImage(image: image, fit: BoxFit.cover),
      ),
    );
    final artwork = _Artwork(image);
    final baked = await _pixels(
      tester,
      Image(
        image: BlurredArtworkProvider(
          artwork,
          viewport: _viewport,
          sigma: _sigma,
        ),
        fit: BoxFit.fill,
      ),
    );

    var worst = 0;
    var brightest = 0;
    for (var i = 0; i < live.length; i++) {
      final difference = (live[i] - baked[i]).abs();
      if (difference > worst) worst = difference;
      if (i % 4 != 3 && baked[i] > brightest) brightest = baked[i];
    }
    debugPrint('worst channel difference: $worst');
    expect(brightest, greaterThan(50), reason: 'the artwork painted');
    // The backdrop's scrim leaves at most 12% of this visible.
    expect(worst, lessThan(16));
  });

  testWidgets('blurs once, into a small image', (tester) async {
    final image = (await tester.runAsync(_blocks))!;
    addTearDown(image.dispose);
    final artwork = _Artwork(image);
    BlurredArtworkProvider provider() => BlurredArtworkProvider(
      artwork,
      viewport: const Size(1280, 720),
      sigma: _sigma,
    );

    for (var i = 0; i < 3; i++) {
      await _pixels(tester, Image(key: ValueKey(i), image: provider()));
    }

    expect(artwork.loads, 1);
    final painted = tester.widget<RawImage>(find.byType(RawImage)).image!;
    expect((painted.width, painted.height), (160, 96));
  });

  testWidgets('reports artwork that fails to load', (tester) async {
    await _pixels(
      tester,
      Image(
        image: BlurredArtworkProvider(
          _Broken(),
          viewport: _viewport,
          sigma: _sigma,
        ),
        errorBuilder: (_, _, _) => const SizedBox(key: Key('failed')),
      ),
    );
    expect(find.byKey(const Key('failed')), findsOneWidget);
  });

  testWidgets('loads again after a failure', (tester) async {
    final image = (await tester.runAsync(_blocks))!;
    addTearDown(image.dispose);
    final artwork = _Flaky(image);
    Widget attempt(int n) => Image(
      key: ValueKey(n),
      image: BlurredArtworkProvider(
        artwork,
        viewport: _viewport,
        sigma: _sigma,
      ),
      errorBuilder: (_, _, _) => const SizedBox(key: Key('failed')),
    );

    await _pixels(tester, attempt(1));
    expect(find.byKey(const Key('failed')), findsOneWidget);

    await _pixels(tester, attempt(2));
    expect(find.byKey(const Key('failed')), findsNothing);
    expect(tester.widget<RawImage>(find.byType(RawImage)).image, isNotNull);
  });

  test('sizes within a bucket share an entry; other inputs do not', () {
    final artwork = _Broken();
    BlurredArtworkProvider at(Size viewport, {double sigma = _sigma}) =>
        BlurredArtworkProvider(artwork, viewport: viewport, sigma: sigma);

    expect(at(const Size(1281, 721)), at(const Size(1300, 740)));
    expect(at(const Size(1281, 721)), isNot(at(const Size(1400, 721))));
    expect(
      at(const Size(1281, 721)),
      isNot(at(const Size(1281, 721), sigma: 10)),
    );
    expect(at(Size.zero).width, greaterThan(0));
  });
}

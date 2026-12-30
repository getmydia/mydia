import 'dart:async';
import 'dart:ui' as ui;

import 'package:flutter/foundation.dart';
import 'package:flutter/painting.dart';

/// [artwork] cropped to fill [viewport] and blurred by [sigma], as one small
/// still image.
///
/// The blur runs once, when the image loads. An `ImageFiltered` widget instead
/// runs it again on every frame the window draws: Impeller, the renderer on
/// every platform but web, keeps no copy of a filtered layer, so even a layer
/// that never repaints pays for its blur while anything else moves. Over a
/// whole window that is one of the most expensive things on screen.
///
/// The result is [downscale] times smaller than [viewport] in each direction.
/// A blur this wide leaves no detail that size could lose, so paint it with
/// `BoxFit.fill` over the viewport and it reads the same.
@immutable
class BlurredArtworkProvider extends ImageProvider<BlurredArtworkProvider> {
  BlurredArtworkProvider(
    this.artwork, {
    required Size viewport,
    required this.sigma,
  }) : width = _bakedLength(viewport.width),
       height = _bakedLength(viewport.height);

  /// Logical pixels per pixel of the blurred image.
  static const int downscale = 8;

  /// Rounds the size up, so dragging a window wider reuses one image for a
  /// range of sizes instead of blurring a new one on every frame.
  static const int _bucket = 8;

  static int _bakedLength(double logical) {
    final buckets = (logical / (downscale * _bucket)).ceil();
    return (buckets < 1 ? 1 : buckets) * _bucket;
  }

  final ImageProvider<Object> artwork;

  /// Gaussian sigma in logical pixels of the viewport.
  final double sigma;

  /// Size of the blurred image, in pixels.
  final int width;
  final int height;

  @override
  Future<BlurredArtworkProvider> obtainKey(ImageConfiguration configuration) =>
      SynchronousFuture(this);

  @override
  ImageStreamCompleter loadImage(
    BlurredArtworkProvider key,
    ImageDecoderCallback decode,
  ) => OneFrameImageStreamCompleter(_load(key));

  Future<ImageInfo> _load(BlurredArtworkProvider key) async {
    try {
      final source = await _firstFrame(artwork);
      try {
        return ImageInfo(
          image: await _blur(source.image),
          debugLabel: 'BlurredArtwork',
        );
      } finally {
        source.dispose();
      }
    } catch (_) {
      // The image cache keeps a failed load, so without this the artwork
      // would stay missing once the connection is back. In a microtask,
      // because the entry may not be in the cache yet.
      scheduleMicrotask(() => PaintingBinding.instance.imageCache.evict(key));
      rethrow;
    }
  }

  Future<ui.Image> _blur(ui.Image source) async {
    final target = Offset.zero & Size(width.toDouble(), height.toDouble());
    final sourceSize = Size(source.width.toDouble(), source.height.toDouble());
    final fitted = applyBoxFit(BoxFit.cover, sourceSize, target.size);
    final recorder = ui.PictureRecorder();
    Canvas(recorder)
      ..saveLayer(
        target,
        Paint()
          ..imageFilter = ui.ImageFilter.blur(
            sigmaX: sigma / downscale,
            sigmaY: sigma / downscale,
            tileMode: TileMode.decal,
          ),
      )
      ..drawImageRect(
        source,
        Alignment.center.inscribe(fitted.source, Offset.zero & sourceSize),
        target,
        Paint()..filterQuality = FilterQuality.medium,
      )
      ..restore();
    final picture = recorder.endRecording();
    try {
      return await picture.toImage(width, height);
    } finally {
      picture.dispose();
    }
  }

  @override
  bool operator ==(Object other) =>
      other is BlurredArtworkProvider &&
      other.artwork == artwork &&
      other.sigma == sigma &&
      other.width == width &&
      other.height == height;

  @override
  int get hashCode => Object.hash(artwork, sigma, width, height);

  @override
  String toString() =>
      'BlurredArtworkProvider($artwork, sigma: $sigma, ${width}x$height)';
}

/// The first frame of [provider]. The caller disposes it.
Future<ImageInfo> _firstFrame(ImageProvider<Object> provider) {
  final completer = Completer<ImageInfo>();
  final stream = provider.resolve(ImageConfiguration.empty);
  late final ImageStreamListener listener;
  listener = ImageStreamListener(
    (info, _) {
      stream.removeListener(listener);
      completer.complete(info);
    },
    onError: (error, stack) {
      stream.removeListener(listener);
      completer.completeError(error, stack);
    },
  );
  stream.addListener(listener);
  return completer.future;
}

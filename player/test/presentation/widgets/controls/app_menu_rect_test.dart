import 'dart:ui';

import 'package:flutter_test/flutter_test.dart';
import 'package:player/presentation/widgets/controls/app_menu.dart';

void main() {
  const overlay = Size(800, 600);
  const menu = Size(220, 150);

  test('below anchor opens below-left aligned', () {
    final rect = appMenuRect(
      anchorRect: const Rect.fromLTWH(100, 100, 50, 40),
      menuSize: menu,
      overlaySize: overlay,
    );
    expect(rect.topLeft, const Offset(100, 140));
    expect(rect.size, menu);
  });

  test('flips above near bottom', () {
    final rect = appMenuRect(
      anchorRect: const Rect.fromLTWH(100, 520, 50, 40),
      menuSize: menu,
      overlaySize: overlay,
    );
    expect(rect.top, 370);
    expect(rect.left, 100);
  });

  test('point anchor near bottom-right stays on screen', () {
    final rect = appMenuRect(
      anchorRect: const Rect.fromLTWH(790, 590, 0, 0),
      menuSize: menu,
      overlaySize: overlay,
    );
    const screen = Rect.fromLTWH(8, 8, 784, 584);
    // Rect.contains excludes the right and bottom edges, so compare the
    // intersection instead: a menu inside the screen is its own overlap.
    expect(screen.intersect(rect), rect);
    expect(rect.left, 572);
    expect(rect.top, 440);
  });

  test('400px phone', () {
    final rect = appMenuRect(
      anchorRect: const Rect.fromLTWH(300, 100, 80, 40),
      menuSize: const Size(300, 150),
      overlaySize: const Size(400, 800),
    );
    expect(rect.left, 92);
    expect(rect.top, 140);
  });

  test('a menu taller than the room above and below clamps to the margin', () {
    final rect = appMenuRect(
      anchorRect: const Rect.fromLTWH(100, 100, 50, 40),
      menuSize: const Size(220, 500),
      overlaySize: overlay,
    );
    expect(rect.top, 8);
  });
}

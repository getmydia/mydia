import 'package:flutter/painting.dart';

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

  test('an anchor below a shrunken window is pulled back on screen', () {
    // Opened at y=700 in an 800px window, which then shrank to 480px.
    final rect = appMenuRect(
      anchorRect: const Rect.fromLTWH(100, 700, 0, 0),
      menuSize: const Size(220, 100),
      overlaySize: const Size(800, 480),
    );
    expect(rect.top, 372);
    expect(rect.bottom, 472);
  });

  test('the safe area is kept clear on every side', () {
    const safeArea = EdgeInsets.fromLTRB(20, 44, 16, 34);
    final clampedTop = appMenuRect(
      anchorRect: const Rect.fromLTWH(100, 30, 50, 40),
      menuSize: const Size(220, 560),
      overlaySize: overlay,
      safeArea: safeArea,
    );
    expect(clampedTop.top, 52);

    final flipped = appMenuRect(
      anchorRect: const Rect.fromLTWH(100, 450, 50, 40),
      menuSize: menu,
      overlaySize: overlay,
      safeArea: safeArea,
    );
    // 490 + 150 would cross 600 - 8 - 34 = 558, so it flips above.
    expect(flipped.top, 300);

    final shifted = appMenuRect(
      anchorRect: const Rect.fromLTWH(700, 100, 0, 0),
      menuSize: menu,
      overlaySize: overlay,
      safeArea: safeArea,
    );
    expect(shifted.right, 800 - 8 - 16);

    final leftEdge = appMenuRect(
      anchorRect: const Rect.fromLTWH(0, 100, 0, 0),
      menuSize: menu,
      overlaySize: overlay,
      safeArea: safeArea,
    );
    expect(leftEdge.left, 28);
  });

  group('appMenuScaleOrigin', () {
    Alignment originFor(Rect anchor, {Size size = menu}) => appMenuScaleOrigin(
      anchorRect: anchor,
      menuRect: appMenuRect(
        anchorRect: anchor,
        menuSize: size,
        overlaySize: overlay,
      ),
    );

    test('below, unshifted: top-left', () {
      expect(
        originFor(const Rect.fromLTWH(100, 100, 50, 40)),
        Alignment.topLeft,
      );
    });

    test('flipped above: bottom-left', () {
      expect(
        originFor(const Rect.fromLTWH(100, 520, 50, 40)),
        Alignment.bottomLeft,
      );
    });

    test('shifted left by the right margin: top-right', () {
      expect(
        originFor(const Rect.fromLTWH(700, 100, 50, 40)),
        Alignment.topRight,
      );
    });

    test('flipped and shifted: bottom-right', () {
      expect(
        originFor(const Rect.fromLTWH(790, 590, 0, 0)),
        Alignment.bottomRight,
      );
    });
  });
}

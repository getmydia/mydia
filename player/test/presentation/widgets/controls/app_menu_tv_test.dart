// On a television the menu's rows drop the highlight pill and take
// FocusEmphasis's grown accent ring, the only sign of focus there. The panel
// must leave room for that ring on every side, or its clip cuts it off.
//
// Requires --dart-define=MYDIA_FORCE_TV=true.

import 'package:flutter_test/flutter_test.dart';
import 'package:material_ui/material_ui.dart';
import 'package:player/core/theme/app_theme.dart';
import 'package:player/core/theme/palette.dart';
import 'package:player/presentation/widgets/controls/app_menu.dart';
import 'package:player/presentation/widgets/controls/app_menu_panel.dart';
import 'package:player/presentation/widgets/focus_emphasis.dart';

import '../../../test_utils/tv_shell_harness.dart';

void main() {
  group('AppMenu on the television tier', () {
    testWidgets('the focused row ring lies inside the panel', (tester) async {
      await tester.pumpWidget(
        MaterialApp(
          theme: AppTheme.build(Palettes.projectionBooth, liquid: false),
          home: Scaffold(
            body: Center(
              child: Builder(
                builder: (context) => TextButton(
                  key: const Key('opener'),
                  onPressed: () => showAppMenu<String>(
                    context,
                    anchor: AppMenuAnchor.below(context),
                    // A label long enough to widen the panel to its cap,
                    // where the ring reaches furthest.
                    entries: const [
                      AppMenuItem(
                        value: 'long',
                        label:
                            'Mark the whole imaginary season of Harbor Lights '
                            'as watched',
                      ),
                      AppMenuItem(value: 'short', label: 'Play'),
                    ],
                  ),
                  child: const Text('Open'),
                ),
              ),
            ),
          ),
        ),
      );
      await tester.tap(find.byKey(const Key('opener')));
      await tester.pumpAndSettle();

      final panel = tester.getRect(find.byKey(AppMenuKeys.panel));
      expect(panel.width, AppMenuPanel.defaultMaxWidth);

      final row = find.byType(AppMenuRow).first;
      final ring = find.descendant(
        of: row,
        matching: find.byKey(FocusEmphasis.ringKey),
      );
      expect(
        (tester.widget<CustomPaint>(ring).foregroundPainter!
                as FocusEmphasisPainter)
            .visible,
        isTrue,
      );

      // The ring is painted gap + width outside the row, then the whole
      // thing grows about the row's centre by the control scale.
      final box = tester.getRect(ring);
      const reach = FocusEmphasis.defaultGap + FocusEmphasis.ringWidth;
      final drawn = Rect.fromCenter(
        center: box.center,
        width: (box.width + 2 * reach) * FocusSize.control.scale,
        height: (box.height + 2 * reach) * FocusSize.control.scale,
      );
      expect(drawn.left, greaterThanOrEqualTo(panel.left));
      expect(drawn.right, lessThanOrEqualTo(panel.right));
      expect(drawn.top, greaterThanOrEqualTo(panel.top));
      expect(drawn.bottom, lessThanOrEqualTo(panel.bottom));
    });
  }, skip: tvSkipReason);
}
